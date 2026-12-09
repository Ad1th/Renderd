//! File transfer on the viewer's side of a session.
//!
//! When the host turns file transfer on for the session
//! (`SessionConfig.files_enabled`), [`start_file_transfer`] receives the
//! host's files into the viewer's inbox and sends the files the user drops
//! on the viewer window. Results for received files go back to the host on
//! Stream 0. With file transfer off, every file stream from the host is
//! refused unread and nothing is sent.

use std::path::{Path, PathBuf};

use renderd_net::file_session;
use renderd_proto::generated::renderd::{envelope::Payload, Envelope};
use renderd_proto::SessionFeatures;
use tokio::sync::mpsc;

/// Most dropped files that wait to be sent. Drops over this are refused.
pub const DROP_QUEUE_LEN: usize = 32;

/// Where the UI thread puts the files dropped on the window.
pub type DropSender = mpsc::Sender<PathBuf>;

/// Why a dropped file is not sent.
#[derive(Debug, thiserror::Error)]
pub enum DropRefusal {
    /// File transfer is off for this session, or no session is up.
    #[error("file transfer is off for this session")]
    Off,
    /// The path is a folder or another thing that is not a regular file.
    #[error("only single files can be sent, not folders")]
    NotAFile,
    /// The file is over the viewer's `max_file_bytes`.
    #[error("the file is {size} bytes, over the {max}-byte limit")]
    TooLarge {
        /// Its size.
        size: u64,
        /// The limit.
        max: u64,
    },
    /// Too many files are already waiting to be sent.
    #[error("{DROP_QUEUE_LEN} files are already waiting to be sent")]
    QueueFull,
    /// The file cannot be read.
    #[error("cannot read the file: {0}")]
    Io(#[from] std::io::Error),
}

/// Checks a dropped path before it is queued: it must be a regular file no
/// larger than `max_bytes`. Returns its size.
///
/// # Errors
/// [`DropRefusal`] says why the path is not sent.
pub fn check_dropped_file(path: &Path, max_bytes: u64) -> Result<u64, DropRefusal> {
    let meta = std::fs::metadata(path)?;
    if !meta.is_file() {
        return Err(DropRefusal::NotAFile);
    }
    let size = meta.len();
    if size > max_bytes {
        return Err(DropRefusal::TooLarge {
            size,
            max: max_bytes,
        });
    }
    Ok(size)
}

/// Checks `path` and queues it on `queue` without waiting.
///
/// # Errors
/// [`DropRefusal`] says why the file was not queued.
pub fn queue_dropped_file(
    queue: Option<&DropSender>,
    path: &Path,
    max_bytes: u64,
) -> Result<u64, DropRefusal> {
    let queue = queue.ok_or(DropRefusal::Off)?;
    let size = check_dropped_file(path, max_bytes)?;
    queue.try_send(path.to_path_buf()).map_err(|e| match e {
        mpsc::error::TrySendError::Full(_) => DropRefusal::QueueFull,
        mpsc::error::TrySendError::Closed(_) => DropRefusal::Off,
    })?;
    Ok(size)
}

/// Starts file transfer for one session.
///
/// With `features.files` off, the host's file streams are refused and
/// `None` is returned. Otherwise the host's files are received into `inbox`
/// (at most `max_bytes` each), a `FileResult` for each goes to `control`
/// for Stream 0, and the returned sender takes dropped files to send.
pub fn start_file_transfer(
    conn: &quinn::Connection,
    features: SessionFeatures,
    inbox: Option<PathBuf>,
    max_bytes: u64,
    control: &mpsc::Sender<Envelope>,
) -> Option<DropSender> {
    if !features.files {
        tokio::spawn(file_session::refuse_file_streams(conn.clone()));
        return None;
    }
    tracing::info!(
        inbox = ?inbox,
        max_file_bytes = max_bytes,
        "File transfer on for this session: drop a file on the window to send it"
    );
    let (results_tx, mut results_rx) = mpsc::channel(16);
    let control = control.clone();
    tokio::spawn(async move {
        while let Some(result) = results_rx.recv().await {
            let envelope = Envelope {
                payload: Some(Payload::FileResult(result)),
            };
            if control.send(envelope).await.is_err() {
                return;
            }
        }
    });
    tokio::spawn(file_session::receive_file_streams(
        conn.clone(),
        inbox,
        max_bytes,
        results_tx,
    ));
    let (drops_tx, drops_rx) = mpsc::channel(DROP_QUEUE_LEN);
    tokio::spawn(file_session::send_queued_files(
        conn.clone(),
        drops_rx,
        max_bytes,
        std::sync::Arc::new(file_session::TransferIds::new()),
    ));
    Some(drops_tx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_a_small_file_is_accepted() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, b"hello").unwrap();
        assert_eq!(check_dropped_file(&file, 5).unwrap(), 5);
    }

    #[test]
    fn test_folders_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(
            check_dropped_file(dir.path(), u64::MAX),
            Err(DropRefusal::NotAFile)
        ));
    }

    #[test]
    fn test_files_over_the_limit_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.bin");
        std::fs::write(&file, [0u8; 10]).unwrap();
        assert!(matches!(
            check_dropped_file(&file, 9),
            Err(DropRefusal::TooLarge { size: 10, max: 9 })
        ));
    }

    #[test]
    fn test_missing_files_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(
            check_dropped_file(&dir.path().join("gone"), 10),
            Err(DropRefusal::Io(_))
        ));
    }

    #[test]
    fn test_queue_refuses_when_off_or_full() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, b"x").unwrap();
        assert!(matches!(
            queue_dropped_file(None, &file, 10),
            Err(DropRefusal::Off)
        ));

        let (tx, mut rx) = mpsc::channel(1);
        assert_eq!(queue_dropped_file(Some(&tx), &file, 10).unwrap(), 1);
        assert!(matches!(
            queue_dropped_file(Some(&tx), &file, 10),
            Err(DropRefusal::QueueFull)
        ));
        assert_eq!(rx.try_recv().unwrap(), file);
        drop(rx);
        assert!(matches!(
            queue_dropped_file(Some(&tx), &file, 10),
            Err(DropRefusal::Off)
        ));
    }

    async fn loopback_pair() -> (quinn::Connection, quinn::Connection) {
        let cert = rcgen::generate_simple_self_signed(vec!["renderd-test".to_string()]).unwrap();
        let cert_der = rustls::pki_types::CertificateDer::from(cert.cert.der().to_vec());
        let key_der = rustls::pki_types::PrivateKeyDer::Pkcs8(cert.key_pair.serialize_der().into());
        let server_tls =
            renderd_net::ServerTlsConfig::from_cert(vec![cert_der], key_der, None).unwrap();
        let client_tls = renderd_net::ClientTlsConfig::with_insecure_skip_verify().unwrap();
        let server =
            renderd_net::QuicServer::bind("127.0.0.1:0".parse().unwrap(), server_tls).unwrap();
        let addr = server.local_addr().unwrap();
        let client = renderd_net::QuicClient::bind_ephemeral().unwrap();
        let accept = tokio::spawn(async move { server.accept().await.unwrap() });
        let viewer = client
            .connect(addr, "renderd-test", client_tls)
            .await
            .unwrap();
        (accept.await.unwrap(), viewer)
    }

    const FILES_ON: SessionFeatures = SessionFeatures {
        clipboard: false,
        files: true,
        audio: false,
    };

    #[tokio::test]
    async fn test_files_cross_both_ways_and_results_reach_stream_0() {
        let (host, viewer) = loopback_pair().await;
        let dir = tempfile::tempdir().unwrap();
        let viewer_inbox = dir.path().join("viewer-inbox");
        let host_inbox = dir.path().join("host-inbox");
        let (control_tx, mut control_rx) = mpsc::channel(8);
        let drops = start_file_transfer(
            &viewer,
            FILES_ON,
            Some(viewer_inbox.clone()),
            1 << 20,
            &control_tx,
        )
        .expect("files are on");

        // Host to viewer: saved in the inbox, a FileResult goes to Stream 0.
        let from_host = dir.path().join("from-host.txt");
        std::fs::write(&from_host, b"hello viewer").unwrap();
        file_session::send_file_on(&host, &from_host, 7, 1 << 20)
            .await
            .unwrap();
        match control_rx.recv().await.unwrap().payload {
            Some(Payload::FileResult(r)) => assert!(r.ok && r.transfer_id == 7, "{r:?}"),
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(
            std::fs::read(viewer_inbox.join("from-host.txt")).unwrap(),
            b"hello viewer"
        );

        // Viewer to host: a dropped file goes out on its own stream.
        let (results_tx, mut results_rx) = mpsc::channel(8);
        tokio::spawn(file_session::receive_file_streams(
            host.clone(),
            Some(host_inbox.clone()),
            1 << 20,
            results_tx,
        ));
        let dropped = dir.path().join("dropped.bin");
        std::fs::write(&dropped, [9u8; 1000]).unwrap();
        queue_dropped_file(Some(&drops), &dropped, 1 << 20).unwrap();
        assert!(results_rx.recv().await.unwrap().ok);
        assert_eq!(
            std::fs::read(host_inbox.join("dropped.bin")).unwrap(),
            [9u8; 1000]
        );
        viewer.close(0u32.into(), b"done");
    }

    #[tokio::test]
    async fn test_host_files_are_refused_when_off() {
        let (host, viewer) = loopback_pair().await;
        let dir = tempfile::tempdir().unwrap();
        let (control_tx, _control_rx) = mpsc::channel(8);
        assert!(start_file_transfer(
            &viewer,
            SessionFeatures::default(),
            Some(dir.path().join("inbox")),
            1 << 20,
            &control_tx,
        )
        .is_none());
        let file = dir.path().join("a.txt");
        std::fs::write(&file, vec![1u8; 300_000]).unwrap();
        let err = file_session::send_file_on(&host, &file, 1, 1 << 20)
            .await
            .unwrap_err();
        assert!(
            matches!(err, renderd_net::file_transfer::SendError::Refused(code) if code == u64::from(file_session::FILE_STREAM_OFF)),
            "{err}"
        );
        assert!(!dir.path().join("inbox").exists());
        viewer.close(0u32.into(), b"done");
    }
}
