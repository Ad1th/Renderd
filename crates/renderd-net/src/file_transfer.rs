//! Sending and receiving one file on a stream.
//!
//! A file stream is the [`FileHeader`] from [`crate::file_stream`] followed
//! by exactly [`FileHeader::size`] bytes. [`send_file`] writes one from a
//! file on disk; [`receive_file`] reads one into a folder. Both work on any
//! tokio reader or writer, so they are tested without QUIC;
//! [`crate::file_session`] runs them on a connection.
//!
//! The receiver checks the announced size against its own limit before it
//! writes anything, writes to a hidden `.part` file next to the final one,
//! and keeps the file only if exactly `size` bytes arrived and their SHA-256
//! matches the header. It then moves the file to a name that does not exist
//! yet. On any failure the `.part` file is deleted. Neither side holds more
//! than one [`FILE_CHUNK_BYTES`] chunk of a file in memory.

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use renderd_proto::FileHeader;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::file_names::{persist_unique, sanitize_file_name};
use crate::file_stream::{read_file_header, write_file_header, FILE_SHA256_LEN};
use crate::NetError;

/// Size of one read or write of file content (64 KiB).
pub const FILE_CHUNK_BYTES: usize = 64 * 1024;

/// How long a receive waits for the next bytes before it gives up.
pub const FILE_STALL_TIMEOUT: Duration = Duration::from_secs(30);

/// A file that arrived whole and was saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedFile {
    /// [`FileHeader::transfer_id`] of the stream.
    pub transfer_id: u64,
    /// Where the file was saved.
    pub path: PathBuf,
    /// Its size in bytes.
    pub size: u64,
}

/// Why a file stream was not saved.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{reason}")]
pub struct ReceiveError {
    /// [`FileHeader::transfer_id`], or `None` if the header did not arrive
    /// or was invalid.
    pub transfer_id: Option<u64>,
    /// What went wrong, for logs and [`FileResult::error`](renderd_proto::FileResult).
    pub reason: String,
}

/// Why a file was not sent.
#[derive(Debug, thiserror::Error)]
pub enum SendError {
    /// The path is a folder or another thing that is not a regular file.
    #[error("{0} is not a regular file")]
    NotAFile(PathBuf),
    /// The file is over the sender's `max_file_bytes`.
    #[error("{path} is {size} bytes, over the {max}-byte limit")]
    TooLarge {
        /// The file.
        path: PathBuf,
        /// Its size.
        size: u64,
        /// The limit.
        max: u64,
    },
    /// The file changed size while it was read.
    #[error("{0} changed while it was being sent")]
    Changed(PathBuf),
    /// The receiver stopped the stream with this error code.
    #[error("the receiver refused the file (code {0})")]
    Refused(u64),
    /// Reading the file failed.
    #[error("cannot read the file: {0}")]
    Io(#[from] io::Error),
    /// Writing the stream failed.
    #[error("cannot send the file: {0}")]
    Net(#[from] NetError),
}

/// The name a file is sent under: its sanitized base name.
#[must_use]
pub fn outgoing_name(path: &Path) -> String {
    sanitize_file_name(
        &path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
    )
}

fn as_u64(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

/// SHA-256 and length of the file at `path`, read in chunks on a blocking
/// thread.
pub async fn hash_file(path: &Path) -> io::Result<([u8; FILE_SHA256_LEN], u64)> {
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || {
        use std::io::Read;
        let mut file = std::fs::File::open(&path)?;
        let mut hasher = Sha256::new();
        let mut buf = vec![0u8; FILE_CHUNK_BYTES];
        let mut len = 0u64;
        loop {
            let n = match file.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            hasher.update(&buf[..n]);
            len += as_u64(n);
        }
        Ok((hasher.finalize().into(), len))
    })
    .await
    .map_err(io::Error::other)?
}

/// Sends the regular file at `path` on `stream`: header, then its content.
///
/// The file is hashed first, then read again as it is sent. Refuses folders
/// and files over `max_bytes`. Does not finish the stream: on success the
/// caller finishes it, on failure the caller resets it so the receiver
/// drops what it got.
///
/// # Errors
/// [`SendError`] says why; the stream may hold part of the file.
pub async fn send_file<W>(
    stream: &mut W,
    path: &Path,
    transfer_id: u64,
    max_bytes: u64,
) -> Result<FileHeader, SendError>
where
    W: AsyncWrite + Unpin,
{
    let meta = tokio::fs::metadata(path).await?;
    if !meta.is_file() {
        return Err(SendError::NotAFile(path.to_path_buf()));
    }
    let size = meta.len();
    if size > max_bytes {
        return Err(SendError::TooLarge {
            path: path.to_path_buf(),
            size,
            max: max_bytes,
        });
    }
    let (sha256, hashed_len) = hash_file(path).await?;
    if hashed_len != size {
        return Err(SendError::Changed(path.to_path_buf()));
    }
    let header = FileHeader {
        name: outgoing_name(path),
        size,
        sha256: sha256.to_vec(),
        transfer_id,
    };

    let mut file = tokio::fs::File::open(path).await?;
    write_file_header(stream, &header).await?;
    let mut buf = vec![0u8; FILE_CHUNK_BYTES];
    let mut remaining = size;
    while remaining > 0 {
        let want = usize::try_from(remaining).map_or(FILE_CHUNK_BYTES, |r| r.min(FILE_CHUNK_BYTES));
        let n = file.read(&mut buf[..want]).await?;
        if n == 0 {
            return Err(SendError::Changed(path.to_path_buf()));
        }
        stream
            .write_all(&buf[..n])
            .await
            .map_err(|e| SendError::Net(NetError::Io(e)))?;
        remaining -= as_u64(n);
    }
    stream
        .flush()
        .await
        .map_err(|e| SendError::Net(NetError::Io(e)))?;
    Ok(header)
}

/// Creates `dir` and its parents if missing; on unix new folders are
/// private to the user (0700).
pub async fn ensure_inbox(dir: &Path) -> io::Result<()> {
    let mut builder = tokio::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    builder.mode(0o700);
    builder.create(dir).await
}

/// Reads one file stream from `stream` into `inbox`.
///
/// Reads the header (capped at
/// [`MAX_FILE_HEADER_SIZE`](crate::MAX_FILE_HEADER_SIZE)), refuses a size
/// over `max_bytes` before it writes anything, streams the content to a
/// `.part` file while hashing it, and saves it under the sanitized name, or a
/// numbered form of it, only if exactly `size` bytes arrived and the SHA-256
/// matches. Creates `inbox` if it is missing.
///
/// # Errors
/// [`ReceiveError`] says why the file was not saved. No `.part` file is left
/// behind.
pub async fn receive_file<R>(
    stream: &mut R,
    inbox: &Path,
    max_bytes: u64,
) -> Result<SavedFile, ReceiveError>
where
    R: AsyncRead + Unpin,
{
    // A sender that opens a stream and never sends its header would hold a
    // receive slot for the rest of the session.
    let header = tokio::time::timeout(FILE_STALL_TIMEOUT, read_file_header(stream))
        .await
        .map_err(|_| ReceiveError {
            transfer_id: None,
            reason: "the sender stopped sending before the file header".to_string(),
        })?
        .map_err(|e| ReceiveError {
            transfer_id: None,
            reason: e.to_string(),
        })?;
    receive_body(stream, &header, inbox, max_bytes)
        .await
        .map(|path| SavedFile {
            transfer_id: header.transfer_id,
            path,
            size: header.size,
        })
        .map_err(|reason| ReceiveError {
            transfer_id: Some(header.transfer_id),
            reason,
        })
}

async fn receive_body<R>(
    stream: &mut R,
    header: &FileHeader,
    inbox: &Path,
    max_bytes: u64,
) -> Result<PathBuf, String>
where
    R: AsyncRead + Unpin,
{
    if header.size > max_bytes {
        return Err(format!(
            "the file is {} bytes, over the receiver's {max_bytes}-byte limit",
            header.size
        ));
    }
    let name = sanitize_file_name(&header.name);
    ensure_inbox(inbox)
        .await
        .map_err(|e| format!("cannot create {}: {e}", inbox.display()))?;

    let token = uuid::Uuid::new_v4().simple().to_string();
    let part = inbox.join(format!(".{name}.{}.part", &token[..16]));
    let mut options = tokio::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options
        .open(&part)
        .await
        .map_err(|e| format!("cannot create {}: {e}", part.display()))?;

    let written = write_body(stream, &mut file, header).await;
    drop(file);
    let saved = match written {
        Ok(()) => persist_unique(&part, inbox, &name)
            .await
            .map_err(|e| format!("cannot save {name}: {e}")),
        Err(e) => Err(e),
    };
    if saved.is_err() {
        let _ = tokio::fs::remove_file(&part).await;
    }
    saved
}

async fn read_some<R>(stream: &mut R, buf: &mut [u8]) -> Result<usize, String>
where
    R: AsyncRead + Unpin,
{
    tokio::time::timeout(FILE_STALL_TIMEOUT, stream.read(buf))
        .await
        .map_err(|_| "the sender stopped sending".to_string())?
        .map_err(|e| format!("the stream failed: {e}"))
}

async fn write_body<R>(
    stream: &mut R,
    file: &mut tokio::fs::File,
    header: &FileHeader,
) -> Result<(), String>
where
    R: AsyncRead + Unpin,
{
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; FILE_CHUNK_BYTES];
    let mut remaining = header.size;
    while remaining > 0 {
        let want = usize::try_from(remaining).map_or(FILE_CHUNK_BYTES, |r| r.min(FILE_CHUNK_BYTES));
        let n = read_some(stream, &mut buf[..want]).await?;
        if n == 0 {
            return Err(format!(
                "the stream ended after {} of {} bytes",
                header.size - remaining,
                header.size
            ));
        }
        hasher.update(&buf[..n]);
        file.write_all(&buf[..n])
            .await
            .map_err(|e| format!("cannot write the file: {e}"))?;
        remaining -= as_u64(n);
    }
    if read_some(stream, &mut buf[..1]).await? != 0 {
        return Err(format!("the stream has more than {} bytes", header.size));
    }
    file.flush()
        .await
        .map_err(|e| format!("cannot write the file: {e}"))?;
    file.sync_all()
        .await
        .map_err(|e| format!("cannot write the file: {e}"))?;
    if hasher.finalize().as_slice() != header.sha256.as_slice() {
        return Err("the SHA-256 of the content does not match the header".to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::duplex;

    fn sha(content: &[u8]) -> Vec<u8> {
        Sha256::digest(content).to_vec()
    }

    fn header(name: &str, size: u64, sha256: Vec<u8>) -> FileHeader {
        FileHeader {
            name: name.to_string(),
            size,
            sha256,
            transfer_id: 7,
        }
    }

    /// A stream holding `header` then `content`, then its end.
    async fn stream_of(header: &FileHeader, content: &[u8]) -> tokio::io::DuplexStream {
        let (mut tx, rx) = duplex(content.len() + 8 * 1024);
        write_file_header(&mut tx, header).await.unwrap();
        tx.write_all(content).await.unwrap();
        drop(tx);
        rx
    }

    fn entries(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .map(|rd| {
                rd.map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    #[tokio::test]
    async fn test_good_file_is_saved() {
        let dir = tempfile::tempdir().unwrap();
        let inbox = dir.path().join("inbox");
        let content = vec![0x5A; FILE_CHUNK_BYTES * 2 + 17];
        let h = header("../evil/report.pdf", as_u64(content.len()), sha(&content));
        let mut rx = stream_of(&h, &content).await;

        let saved = receive_file(&mut rx, &inbox, 1 << 20).await.unwrap();
        assert_eq!(saved.transfer_id, 7);
        assert_eq!(saved.size, as_u64(content.len()));
        assert_eq!(saved.path, inbox.join("report.pdf"));
        assert_eq!(std::fs::read(&saved.path).unwrap(), content);
        assert_eq!(entries(&inbox), ["report.pdf"]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&inbox).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
    }

    #[tokio::test]
    async fn test_empty_file_is_saved() {
        let dir = tempfile::tempdir().unwrap();
        let mut rx = stream_of(&header("empty", 0, sha(b"")), b"").await;
        let saved = receive_file(&mut rx, dir.path(), 10).await.unwrap();
        assert_eq!(std::fs::read(saved.path).unwrap(), b"");
    }

    #[tokio::test]
    async fn test_existing_file_is_not_replaced() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), b"mine").unwrap();
        let mut rx = stream_of(&header("a.txt", 5, sha(b"yours")), b"yours").await;
        let saved = receive_file(&mut rx, dir.path(), 10).await.unwrap();
        assert_eq!(saved.path, dir.path().join("a (1).txt"));
        assert_eq!(std::fs::read(dir.path().join("a.txt")).unwrap(), b"mine");
    }

    #[tokio::test]
    async fn test_short_stream_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let mut rx = stream_of(&header("a.txt", 10, sha(b"0123456789")), b"01234").await;
        let err = receive_file(&mut rx, dir.path(), 100).await.unwrap_err();
        assert_eq!(err.transfer_id, Some(7));
        assert!(err.reason.contains("ended after 5 of 10"), "{err}");
        assert_eq!(entries(dir.path()), Vec::<String>::new());
    }

    #[tokio::test]
    async fn test_long_stream_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let mut rx = stream_of(&header("a.txt", 3, sha(b"abc")), b"abcdef").await;
        let err = receive_file(&mut rx, dir.path(), 100).await.unwrap_err();
        assert!(err.reason.contains("more than 3 bytes"), "{err}");
        assert_eq!(entries(dir.path()), Vec::<String>::new());
    }

    #[tokio::test]
    async fn test_bad_hash_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let mut rx = stream_of(&header("a.txt", 3, sha(b"xyz")), b"abc").await;
        let err = receive_file(&mut rx, dir.path(), 100).await.unwrap_err();
        assert!(err.reason.contains("SHA-256"), "{err}");
        assert_eq!(entries(dir.path()), Vec::<String>::new());
    }

    #[tokio::test]
    async fn test_oversize_file_is_refused_before_writing() {
        let dir = tempfile::tempdir().unwrap();
        let inbox = dir.path().join("inbox");
        // Only the header is sent: the receiver must not wait for content.
        let mut rx = stream_of(&header("big.bin", 1 << 40, sha(b"")), b"").await;
        let err = receive_file(&mut rx, &inbox, 1 << 30).await.unwrap_err();
        assert_eq!(err.transfer_id, Some(7));
        assert!(err.reason.contains("limit"), "{err}");
        assert!(!inbox.exists(), "nothing is created for a refused file");
    }

    #[tokio::test]
    async fn test_bad_header_has_no_transfer_id() {
        let dir = tempfile::tempdir().unwrap();
        let (mut tx, mut rx) = duplex(64);
        tx.write_all(&[0, 0]).await.unwrap();
        drop(tx);
        let err = receive_file(&mut rx, dir.path(), 100).await.unwrap_err();
        assert_eq!(err.transfer_id, None);
    }

    #[tokio::test]
    async fn test_part_file_is_removed_on_failure_and_hidden_until_done() {
        let dir = tempfile::tempdir().unwrap();
        let inbox = dir.path().to_path_buf();
        let (mut tx, mut rx) = duplex(1024);
        let h = header("a.txt", 10, sha(b"0123456789"));
        let receiver = tokio::spawn(async move { receive_file(&mut rx, &inbox, 100).await });
        write_file_header(&mut tx, &h).await.unwrap();
        tx.write_all(b"0123").await.unwrap();

        // While the transfer runs, only a hidden .part file exists.
        let mut seen = Vec::new();
        for _ in 0..100 {
            seen = entries(dir.path());
            if !seen.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(seen.len(), 1, "{seen:?}");
        assert!(seen[0].starts_with(".a.txt."), "{seen:?}");
        assert_eq!(Path::new(&seen[0]).extension(), Some("part".as_ref()));

        drop(tx);
        assert!(receiver.await.unwrap().is_err());
        assert_eq!(entries(dir.path()), Vec::<String>::new());
    }

    #[tokio::test]
    async fn test_send_then_receive_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("photo.jpg");
        let content: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(&src, &content).unwrap();
        let inbox = dir.path().join("inbox");

        let (mut tx, mut rx) = duplex(16 * 1024);
        let receiver = tokio::spawn({
            let inbox = inbox.clone();
            async move { receive_file(&mut rx, &inbox, 1 << 20).await }
        });
        let sent = send_file(&mut tx, &src, 9, 1 << 20).await.unwrap();
        drop(tx);
        assert_eq!(sent.name, "photo.jpg");
        assert_eq!(sent.size, as_u64(content.len()));
        assert_eq!(sent.sha256, sha(&content));

        let saved = receiver.await.unwrap().unwrap();
        assert_eq!(saved.transfer_id, 9);
        assert_eq!(std::fs::read(saved.path).unwrap(), content);
    }

    #[tokio::test]
    async fn test_send_refuses_folders_and_large_files() {
        let dir = tempfile::tempdir().unwrap();
        let (mut tx, _rx) = duplex(1024);
        let err = send_file(&mut tx, dir.path(), 1, 100).await.unwrap_err();
        assert!(matches!(err, SendError::NotAFile(_)), "{err}");

        let big = dir.path().join("big");
        std::fs::write(&big, [0u8; 101]).unwrap();
        let err = send_file(&mut tx, &big, 1, 100).await.unwrap_err();
        assert!(
            matches!(err, SendError::TooLarge { size: 101, .. }),
            "{err}"
        );

        let err = send_file(&mut tx, &dir.path().join("missing"), 1, 100)
            .await
            .unwrap_err();
        assert!(matches!(err, SendError::Io(_)), "{err}");
    }
}
