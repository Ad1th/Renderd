//! Control stream framing for length-prefixed Protobuf envelope serialization over QUIC Stream 0.

use prost::Message;
use renderd_proto::Envelope;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::error::NetError;

/// Maximum allowable control plane message payload size (64 KiB).
///
/// Control messages (`SessionHello`, `SessionConfig`, stats, NACKs) are a few
/// hundred bytes; even the codec parameter sets in `SessionConfig` are well
/// under 1 KiB. A larger cap only lets an unauthenticated peer make the host
/// hold big buffers for a stream it never finishes.
pub const MAX_CONTROL_MESSAGE_SIZE: usize = 64 * 1024;

/// Buffer capacity reserved before any payload byte has arrived.
///
/// The length prefix is the peer's claim, not proof. Reserving only this much
/// up front, and growing as bytes really arrive, means a peer that sends a
/// large prefix and then stalls costs the host almost nothing.
const INITIAL_PAYLOAD_CAPACITY: usize = 4 * 1024;

/// Serializes and writes a 4-byte length-prefixed [`Envelope`] to an asynchronous stream.
///
/// # Errors
/// Returns [`NetError::Framing`] if encoding fails or [`NetError::Io`] if socket write fails.
pub async fn send_control<W>(stream: &mut W, msg: &Envelope) -> Result<(), NetError>
where
    W: AsyncWriteExt + Unpin,
{
    let mut payload_buf = Vec::with_capacity(msg.encoded_len());
    msg.encode(&mut payload_buf)
        .map_err(|e| NetError::Framing(format!("Failed to encode protobuf envelope: {e}")))?;

    if payload_buf.len() > MAX_CONTROL_MESSAGE_SIZE {
        return Err(NetError::Framing(format!(
            "Payload size {} exceeds maximum threshold {}",
            payload_buf.len(),
            MAX_CONTROL_MESSAGE_SIZE
        )));
    }

    let len_prefix = u32::try_from(payload_buf.len())
        .map_err(|_| NetError::Framing("Payload length exceeds u32 limit".to_string()))?
        .to_be_bytes();
    stream.write_all(&len_prefix).await?;
    stream.write_all(&payload_buf).await?;
    stream.flush().await?;

    Ok(())
}

/// Reads and deserializes a 4-byte length-prefixed [`Envelope`] from an asynchronous stream.
///
/// # Errors
/// Returns [`NetError::Framing`] if header decoding, size check, or protobuf decoding fails,
/// or [`NetError::Io`] if socket read fails or EOF is encountered before reading complete message.
pub async fn recv_control<R>(stream: &mut R) -> Result<Envelope, NetError>
where
    R: AsyncReadExt + Unpin,
{
    let mut len_bytes = [0u8; 4];
    stream.read_exact(&mut len_bytes).await.map_err(|e| {
        if e.kind() == std::io::ErrorKind::UnexpectedEof {
            NetError::Framing("Connection closed while reading length prefix".to_string())
        } else {
            NetError::Io(e)
        }
    })?;

    let payload_len = u32::from_be_bytes(len_bytes) as usize;
    if payload_len > MAX_CONTROL_MESSAGE_SIZE {
        return Err(NetError::Framing(format!(
            "Incoming payload size {payload_len} exceeds maximum allowed size {MAX_CONTROL_MESSAGE_SIZE}"
        )));
    }

    let mut payload_buf = Vec::with_capacity(payload_len.min(INITIAL_PAYLOAD_CAPACITY));
    let read = (&mut *stream)
        .take(payload_len as u64)
        .read_to_end(&mut payload_buf)
        .await?;
    if read < payload_len {
        return Err(NetError::Framing(
            "Connection closed while reading payload bytes".to_string(),
        ));
    }

    let envelope = Envelope::decode(&payload_buf[..])
        .map_err(|e| NetError::Framing(format!("Failed to decode protobuf envelope: {e}")))?;

    Ok(envelope)
}

/// Writes every [`Envelope`] that arrives on `outbound` to `stream`, in order,
/// until every sender is dropped or a write fails.
///
/// This lets several tasks or threads share one Stream 0 send half: each holds
/// a clone of the [`tokio::sync::mpsc::Sender`]. A message that cannot be
/// framed (for example, one over [`MAX_CONTROL_MESSAGE_SIZE`]) is logged and
/// skipped; it does not end the writer.
pub async fn run_control_writer<W>(
    mut stream: W,
    mut outbound: tokio::sync::mpsc::Receiver<Envelope>,
) where
    W: AsyncWriteExt + Unpin,
{
    while let Some(envelope) = outbound.recv().await {
        match send_control(&mut stream, &envelope).await {
            Ok(()) => {}
            Err(NetError::Framing(e)) => {
                tracing::warn!("Dropping a control message that cannot be sent: {e}");
            }
            Err(e) => {
                tracing::debug!("Control writer stopped: {e}");
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use renderd_proto::generated::renderd::{envelope, SessionHello, VsyncReport};
    use tokio::io::duplex;

    #[tokio::test]
    async fn test_send_recv_control_single_and_multiple() {
        let (mut client, mut server) = duplex(1024);

        let env1 = Envelope {
            payload: Some(envelope::Payload::Hello(SessionHello {
                protocol_version: 1,
                min_required_version: 1,
                viewer_id: "viewer-123".to_string(),
                supported_codecs: vec!["hevc".to_string()],
                max_decode_bitrate_kbps: 50_000,
                display: None,
                hw_decode_available: true,
                session_nonce: "nonce-456".to_string(),
                ..SessionHello::default()
            })),
        };

        let env2 = Envelope {
            payload: Some(envelope::Payload::VsyncReport(VsyncReport {
                vsync_period_ns: 16_666_666,
                vsync_phase_ns: 100_000_000,
                clock_epoch_ns: 200_000_000,
            })),
        };

        // Send sequential envelopes
        send_control(&mut client, &env1).await.unwrap();
        send_control(&mut client, &env2).await.unwrap();

        // Receive sequential envelopes
        let recv1 = recv_control(&mut server).await.unwrap();
        let recv2 = recv_control(&mut server).await.unwrap();

        assert_eq!(recv1, env1);
        assert_eq!(recv2, env2);
    }

    /// A length prefix above the cap is refused before any payload is read, so
    /// the old 16 MB prefix attack (#146) gets nothing allocated.
    #[tokio::test]
    async fn test_oversized_length_prefix_is_rejected_at_once() {
        let (mut client, mut server) = duplex(64);
        let just_over = u32::try_from(MAX_CONTROL_MESSAGE_SIZE + 1).unwrap();
        for len in [16 * 1024 * 1024_u32, just_over] {
            client.write_all(&len.to_be_bytes()).await.unwrap();
            let err = recv_control(&mut server).await.unwrap_err();
            assert!(matches!(err, NetError::Framing(_)), "{err:?}");
        }
    }

    /// A prefix inside the cap that the peer never fills reserves only a small
    /// buffer, and a stream that ends early is a framing error.
    #[tokio::test]
    async fn test_short_payload_is_a_framing_error() {
        let (mut client, mut server) = duplex(1024);
        let len = u32::try_from(MAX_CONTROL_MESSAGE_SIZE).unwrap();
        client.write_all(&len.to_be_bytes()).await.unwrap();
        client.write_all(&[0u8; 10]).await.unwrap();
        drop(client);
        let err = recv_control(&mut server).await.unwrap_err();
        assert!(matches!(err, NetError::Framing(_)), "{err:?}");
    }

    /// The largest allowed message still round-trips.
    #[tokio::test]
    async fn test_message_at_the_cap_round_trips() {
        let (mut client, mut server) = duplex(MAX_CONTROL_MESSAGE_SIZE + 4);
        let payload = vec![0u8; MAX_CONTROL_MESSAGE_SIZE];
        let len = u32::try_from(payload.len()).unwrap();
        client.write_all(&len.to_be_bytes()).await.unwrap();
        client.write_all(&payload).await.unwrap();
        // All zero bytes decode as field 0, which prost rejects; what matters is
        // that the whole payload was read and handed to the decoder.
        let err = recv_control(&mut server).await.unwrap_err();
        assert!(
            matches!(&err, NetError::Framing(m) if m.contains("decode")),
            "{err:?}"
        );
    }

    #[tokio::test]
    async fn test_control_writer_skips_oversized_and_keeps_order() {
        let (client, mut server) = duplex(4 * MAX_CONTROL_MESSAGE_SIZE);
        let (tx, rx) = tokio::sync::mpsc::channel(8);
        let hello = |id: &str| Envelope {
            payload: Some(envelope::Payload::Hello(SessionHello {
                viewer_id: id.to_string(),
                ..Default::default()
            })),
        };
        tx.send(hello("first")).await.unwrap();
        tx.send(hello(&"x".repeat(MAX_CONTROL_MESSAGE_SIZE + 1)))
            .await
            .unwrap();
        tx.send(hello("second")).await.unwrap();
        drop(tx);
        run_control_writer(client, rx).await;

        assert_eq!(recv_control(&mut server).await.unwrap(), hello("first"));
        assert_eq!(recv_control(&mut server).await.unwrap(), hello("second"));
        assert!(recv_control(&mut server).await.is_err());
    }
}
