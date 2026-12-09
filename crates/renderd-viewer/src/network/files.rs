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
}
