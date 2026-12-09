//! File stream framing: the [`FileHeader`] at the start of each QUIC
//! unidirectional stream that carries one file.
//!
//! A file stream is a 4-byte big-endian length, a [`FileHeader`] of that
//! length, then exactly [`FileHeader::size`] bytes of file content, then the
//! stream finishes. The header is capped at [`MAX_FILE_HEADER_SIZE`], so a
//! peer cannot make the receiver buffer a large header before any check.

use prost::Message;
use renderd_proto::FileHeader;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::error::NetError;

/// Largest encoded [`FileHeader`] either side sends or accepts (4 KiB).
///
/// A header is a file name, two integers and a 32-byte hash: a few hundred
/// bytes even with a long name.
pub const MAX_FILE_HEADER_SIZE: usize = 4 * 1024;

/// Length of [`FileHeader::sha256`].
pub const FILE_SHA256_LEN: usize = 32;

/// Checks the fields both ends depend on.
fn check_header(header: &FileHeader) -> Result<(), NetError> {
    if header.sha256.len() != FILE_SHA256_LEN {
        return Err(NetError::Framing(format!(
            "FileHeader sha256 is {} bytes, expected {FILE_SHA256_LEN}",
            header.sha256.len()
        )));
    }
    if header.name.is_empty() {
        return Err(NetError::Framing("FileHeader name is empty".to_string()));
    }
    Ok(())
}

/// Writes the length-prefixed [`FileHeader`] that starts a file stream.
///
/// The caller then writes [`FileHeader::size`] bytes of content and finishes
/// the stream.
///
/// # Errors
/// Returns [`NetError::Framing`] if the header is invalid or encodes to more
/// than [`MAX_FILE_HEADER_SIZE`] bytes, or [`NetError::Io`] if the write fails.
pub async fn write_file_header<W>(stream: &mut W, header: &FileHeader) -> Result<(), NetError>
where
    W: AsyncWriteExt + Unpin,
{
    check_header(header)?;
    let payload = header.encode_to_vec();
    if payload.len() > MAX_FILE_HEADER_SIZE {
        return Err(NetError::Framing(format!(
            "FileHeader of {} bytes exceeds the {MAX_FILE_HEADER_SIZE}-byte cap",
            payload.len()
        )));
    }
    let len = u32::try_from(payload.len())
        .map_err(|_| NetError::Framing("FileHeader length exceeds u32".to_string()))?;
    stream.write_all(&len.to_be_bytes()).await?;
    stream.write_all(&payload).await?;
    Ok(())
}

/// Reads the length-prefixed [`FileHeader`] at the start of a file stream.
///
/// On success the stream is positioned at the first content byte.
///
/// # Errors
/// Returns [`NetError::Framing`] if the length is over
/// [`MAX_FILE_HEADER_SIZE`], the stream ends early, the header does not decode,
/// or its hash is not 32 bytes; [`NetError::Io`] if the read fails.
pub async fn read_file_header<R>(stream: &mut R) -> Result<FileHeader, NetError>
where
    R: AsyncReadExt + Unpin,
{
    let mut len_bytes = [0u8; 4];
    stream.read_exact(&mut len_bytes).await.map_err(|e| {
        if e.kind() == std::io::ErrorKind::UnexpectedEof {
            NetError::Framing("File stream ended before its header length".to_string())
        } else {
            NetError::Io(e)
        }
    })?;
    let len = u32::from_be_bytes(len_bytes) as usize;
    if len > MAX_FILE_HEADER_SIZE {
        return Err(NetError::Framing(format!(
            "FileHeader length {len} exceeds the {MAX_FILE_HEADER_SIZE}-byte cap"
        )));
    }
    let mut payload = vec![0u8; len];
    stream.read_exact(&mut payload).await.map_err(|e| {
        if e.kind() == std::io::ErrorKind::UnexpectedEof {
            NetError::Framing("File stream ended inside its header".to_string())
        } else {
            NetError::Io(e)
        }
    })?;
    let header = FileHeader::decode(&payload[..])
        .map_err(|e| NetError::Framing(format!("Failed to decode FileHeader: {e}")))?;
    check_header(&header)?;
    Ok(header)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::duplex;

    fn header(name: &str) -> FileHeader {
        FileHeader {
            name: name.to_string(),
            size: 5,
            sha256: vec![0xAB; FILE_SHA256_LEN],
            transfer_id: 42,
        }
    }

    #[tokio::test]
    async fn test_header_round_trips_and_leaves_content_next() {
        let (mut tx, mut rx) = duplex(8 * 1024);
        write_file_header(&mut tx, &header("notes.txt"))
            .await
            .unwrap();
        tx.write_all(b"hello").await.unwrap();
        drop(tx);

        assert_eq!(
            read_file_header(&mut rx).await.unwrap(),
            header("notes.txt")
        );
        let mut content = Vec::new();
        rx.read_to_end(&mut content).await.unwrap();
        assert_eq!(content, b"hello");
    }

    #[tokio::test]
    async fn test_oversized_length_is_refused_before_reading() {
        let (mut tx, mut rx) = duplex(64);
        let len = u32::try_from(MAX_FILE_HEADER_SIZE + 1).unwrap();
        tx.write_all(&len.to_be_bytes()).await.unwrap();
        let err = read_file_header(&mut rx).await.unwrap_err();
        assert!(matches!(err, NetError::Framing(_)), "{err:?}");
    }

    #[tokio::test]
    async fn test_oversized_header_is_not_sent() {
        let (mut tx, _rx) = duplex(64);
        let long = "a".repeat(MAX_FILE_HEADER_SIZE);
        let err = write_file_header(&mut tx, &header(&long))
            .await
            .unwrap_err();
        assert!(matches!(err, NetError::Framing(_)), "{err:?}");
    }

    #[tokio::test]
    async fn test_bad_hash_and_empty_name_are_refused() {
        let (mut tx, _rx) = duplex(1024);
        let mut bad = header("a");
        bad.sha256.truncate(31);
        assert!(write_file_header(&mut tx, &bad).await.is_err());
        assert!(write_file_header(&mut tx, &header("")).await.is_err());

        // The reader checks too, whatever the sender did.
        let (mut tx, mut rx) = duplex(1024);
        let payload = bad.encode_to_vec();
        let len = u32::try_from(payload.len()).unwrap();
        tx.write_all(&len.to_be_bytes()).await.unwrap();
        tx.write_all(&payload).await.unwrap();
        assert!(read_file_header(&mut rx).await.is_err());
    }

    #[tokio::test]
    async fn test_stream_ending_inside_the_header_is_an_error() {
        let (mut tx, mut rx) = duplex(1024);
        tx.write_all(&100_u32.to_be_bytes()).await.unwrap();
        tx.write_all(&[0u8; 10]).await.unwrap();
        drop(tx);
        let err = read_file_header(&mut rx).await.unwrap_err();
        assert!(matches!(err, NetError::Framing(_)), "{err:?}");
    }
}
