//! File transfer on a live QUIC connection.
//!
//! Each file rides its own unidirectional stream (see
//! [`crate::file_transfer`]). The receiving side runs
//! [`receive_file_streams`], which takes at most
//! [`MAX_CONCURRENT_FILE_RECEIVES`] files at a time and reports each one with
//! a [`FileResult`] for Stream 0. A side with file transfer off runs
//! [`refuse_file_streams`] instead, so the peer's streams are stopped at once
//! and nothing is read. The host's outbox folder is sent by [`run_outbox`].

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use renderd_proto::generated::renderd::{envelope, Envelope};
use renderd_proto::{FileHeader, FileResult};
use tokio::sync::{mpsc, Semaphore};

use crate::file_names::persist_unique;
use crate::file_transfer::{outgoing_name, receive_file, send_file, SendError};

/// Most file streams one side reads at the same time. Streams over this are
/// stopped with [`FILE_STREAM_BUSY`].
pub const MAX_CONCURRENT_FILE_RECEIVES: usize = 4;

/// Stop code: file transfer is off for this session.
pub const FILE_STREAM_OFF: u32 = 0x4601;
/// Stop code: the receiver is already taking
/// [`MAX_CONCURRENT_FILE_RECEIVES`] files.
pub const FILE_STREAM_BUSY: u32 = 0x4602;
/// Stop code: the file was refused or could not be saved; a [`FileResult`]
/// says why when the header arrived.
pub const FILE_STREAM_FAILED: u32 = 0x4603;
/// Reset code: the sender could not read the file to the end.
pub const FILE_STREAM_ABORTED: u32 = 0x4604;

/// How often [`run_outbox`] looks at the outbox folder.
pub const OUTBOX_POLL: Duration = Duration::from_secs(1);

/// Folder inside the outbox that sent files move to.
pub const OUTBOX_SENT_DIR: &str = "sent";

/// Hands out [`FileHeader::transfer_id`]s, unique in one session.
#[derive(Debug)]
pub struct TransferIds(AtomicU64);

impl TransferIds {
    /// Starts at 1.
    #[must_use]
    pub const fn new() -> Self {
        Self(AtomicU64::new(1))
    }

    /// The next id.
    pub fn next(&self) -> u64 {
        self.0.fetch_add(1, Ordering::Relaxed)
    }
}

impl Default for TransferIds {
    fn default() -> Self {
        Self::new()
    }
}

const fn code(value: u32) -> quinn::VarInt {
    quinn::VarInt::from_u32(value)
}

/// Stops every file stream the peer opens, without reading it, until the
/// connection closes. For sessions with file transfer off.
pub async fn refuse_file_streams(conn: quinn::Connection) {
    let mut logged = false;
    while let Ok(mut stream) = conn.accept_uni().await {
        let _ = stream.stop(code(FILE_STREAM_OFF));
        if !logged {
            logged = true;
            tracing::debug!("Peer opened a file stream but file transfer is off; refusing it");
        }
    }
}

/// Receives the peer's file streams into `inbox` until the connection closes.
///
/// At most [`MAX_CONCURRENT_FILE_RECEIVES`] files are read at once; other
/// streams are stopped with [`FILE_STREAM_BUSY`]. Each file larger than
/// `max_bytes` is refused before anything is written. A [`FileResult`] for
/// every stream whose header arrived goes to `control`, the session's
/// Stream 0 queue (see [`crate::framing::run_control_writer`]). With no
/// `inbox`, every stream is stopped.
pub async fn receive_file_streams(
    conn: quinn::Connection,
    inbox: Option<PathBuf>,
    max_bytes: u64,
    control: mpsc::Sender<Envelope>,
) {
    let Some(inbox) = inbox else {
        tracing::warn!(
            "File transfer is on but there is no folder for received files (no home folder and no file_inbox); refusing files"
        );
        refuse_file_streams(conn).await;
        return;
    };
    let slots = Arc::new(Semaphore::new(MAX_CONCURRENT_FILE_RECEIVES));
    while let Ok(mut stream) = conn.accept_uni().await {
        let Ok(permit) = Arc::clone(&slots).try_acquire_owned() else {
            tracing::warn!(
                "Peer sent more than {MAX_CONCURRENT_FILE_RECEIVES} files at once; refusing one"
            );
            let _ = stream.stop(code(FILE_STREAM_BUSY));
            continue;
        };
        let inbox = inbox.clone();
        let control = control.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let result = match receive_file(&mut stream, &inbox, max_bytes).await {
                Ok(saved) => {
                    tracing::info!(
                        path = %saved.path.display(),
                        bytes = saved.size,
                        "Received a file"
                    );
                    FileResult {
                        transfer_id: saved.transfer_id,
                        ok: true,
                        error: String::new(),
                    }
                }
                Err(e) => {
                    tracing::warn!(reason = %e, "Dropped an incoming file");
                    let _ = stream.stop(code(FILE_STREAM_FAILED));
                    let Some(transfer_id) = e.transfer_id else {
                        return;
                    };
                    FileResult {
                        transfer_id,
                        ok: false,
                        error: e.reason,
                    }
                }
            };
            let envelope = Envelope {
                payload: Some(envelope::Payload::FileResult(result)),
            };
            let _ = control.send(envelope).await;
        });
    }
}

/// Logs what the peer reported about a file this side sent.
pub fn log_file_result(result: &FileResult) {
    if result.ok {
        tracing::info!(
            transfer_id = result.transfer_id,
            "The other computer saved the file"
        );
    } else {
        tracing::warn!(
            transfer_id = result.transfer_id,
            reason = %result.error,
            "The other computer did not save the file"
        );
    }
}

/// Sends the file at `path` on a new stream of `conn` and waits until the
/// peer has all of it.
///
/// # Errors
/// [`SendError`] says why; [`SendError::Refused`] when the peer stopped the
/// stream (file transfer off, busy, or the file was refused).
pub async fn send_file_on(
    conn: &quinn::Connection,
    path: &Path,
    transfer_id: u64,
    max_bytes: u64,
) -> Result<FileHeader, SendError> {
    let mut stream = conn
        .open_uni()
        .await
        .map_err(|e| SendError::Net(crate::NetError::Connection(e.to_string())))?;
    let header = match send_file(&mut stream, path, transfer_id, max_bytes).await {
        Ok(header) => header,
        Err(e) => {
            // A stopped stream fails the write; report the peer's reason.
            if let Ok(Some(stop)) = tokio::time::timeout(Duration::ZERO, stream.stopped())
                .await
                .unwrap_or(Ok(None))
            {
                return Err(SendError::Refused(stop.into_inner()));
            }
            let _ = stream.reset(code(FILE_STREAM_ABORTED));
            return Err(e);
        }
    };
    let _ = stream.finish();
    match stream.stopped().await {
        Ok(None) => Ok(header),
        Ok(Some(stop)) => Err(SendError::Refused(stop.into_inner())),
        Err(e) => Err(SendError::Net(crate::NetError::Connection(e.to_string()))),
    }
}

/// Sends each path from `paths` on `conn`, one at a time, until `paths`
/// closes or the connection does. Failures are logged. `paths` is bounded,
/// so the queue of files waiting to go out cannot grow without limit.
pub async fn send_queued_files(
    conn: quinn::Connection,
    mut paths: mpsc::Receiver<PathBuf>,
    max_bytes: u64,
    ids: Arc<TransferIds>,
) {
    while let Some(path) = paths.recv().await {
        if conn.close_reason().is_some() {
            return;
        }
        let transfer_id = ids.next();
        match send_file_on(&conn, &path, transfer_id, max_bytes).await {
            Ok(header) => tracing::info!(
                transfer_id,
                name = %header.name,
                bytes = header.size,
                "Sent a file"
            ),
            Err(e) => tracing::warn!(transfer_id, path = %path.display(), "File not sent: {e}"),
        }
    }
}

/// Size and modification time of an outbox file, compared across polls.
type Stamp = (u64, Option<SystemTime>);

/// The regular files directly in `dir`, without hidden files, symlinks and
/// folders.
pub async fn scan_outbox(dir: &Path) -> io::Result<HashMap<PathBuf, (u64, Option<SystemTime>)>> {
    let mut found = HashMap::new();
    let mut entries = tokio::fs::read_dir(dir).await?;
    while let Some(entry) = entries.next_entry().await? {
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        // `DirEntry::metadata` does not follow symlinks.
        let Ok(meta) = entry.metadata().await else {
            continue;
        };
        if !meta.file_type().is_file() {
            continue;
        }
        found.insert(entry.path(), (meta.len(), meta.modified().ok()));
    }
    Ok(found)
}

/// Which outbox files are ready: those whose size and time did not change
/// between two polls.
#[derive(Debug, Default)]
pub struct OutboxTracker {
    previous: HashMap<PathBuf, Stamp>,
    failed: HashMap<PathBuf, Stamp>,
}

impl OutboxTracker {
    /// Records one poll and returns the files to send now, in name order.
    pub fn ready(&mut self, current: HashMap<PathBuf, Stamp>) -> Vec<PathBuf> {
        self.failed
            .retain(|path, stamp| current.get(path) == Some(stamp));
        let mut ready: Vec<PathBuf> = current
            .iter()
            .filter(|(path, stamp)| {
                self.previous.get(*path) == Some(*stamp) && self.failed.get(*path) != Some(*stamp)
            })
            .map(|(path, _)| path.clone())
            .collect();
        ready.sort();
        self.previous = current;
        ready
    }

    /// Marks `path` as failed, so it is not sent again until it changes.
    pub fn failed(&mut self, path: &Path) {
        if let Some(stamp) = self.previous.get(path) {
            self.failed.insert(path.to_path_buf(), *stamp);
        }
    }
}

/// Moves a sent file into `<outbox>/sent/` without replacing anything there.
pub async fn move_to_sent(outbox: &Path, path: &Path) -> io::Result<PathBuf> {
    let sent = outbox.join(OUTBOX_SENT_DIR);
    tokio::fs::create_dir_all(&sent).await?;
    persist_unique(path, &sent, &outgoing_name(path)).await
}

/// Sends the files that appear in `outbox` until the connection closes.
///
/// Every [`OUTBOX_POLL`] the folder is listed; a regular file whose size and
/// time are the same as at the last poll is sent, then moved to
/// `<outbox>/sent/`. Hidden files, symlinks and folders are left alone. A
/// file that fails is tried again only after it changes.
pub async fn run_outbox(
    conn: quinn::Connection,
    outbox: PathBuf,
    max_bytes: u64,
    ids: Arc<TransferIds>,
) {
    let mut tracker = OutboxTracker::default();
    let mut missing_logged = false;
    let mut interval = tokio::time::interval(OUTBOX_POLL);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = conn.closed() => return,
            _ = interval.tick() => {}
        }
        let current = match scan_outbox(&outbox).await {
            Ok(current) => {
                missing_logged = false;
                current
            }
            Err(e) => {
                if !missing_logged {
                    missing_logged = true;
                    tracing::warn!(outbox = %outbox.display(), "Cannot read the file outbox: {e}");
                }
                continue;
            }
        };
        for path in tracker.ready(current) {
            if conn.close_reason().is_some() {
                return;
            }
            let transfer_id = ids.next();
            match send_file_on(&conn, &path, transfer_id, max_bytes).await {
                Ok(header) => {
                    tracing::info!(
                        transfer_id,
                        name = %header.name,
                        bytes = header.size,
                        "Sent a file from the outbox"
                    );
                    if let Err(e) = move_to_sent(&outbox, &path).await {
                        tracing::warn!(path = %path.display(), "Cannot move a sent file: {e}");
                        tracker.failed(&path);
                    }
                }
                Err(e) => {
                    tracing::warn!(transfer_id, path = %path.display(), "Outbox file not sent: {e}");
                    tracker.failed(&path);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: [PathBuf; 0] = [];

    fn stamp(len: u64) -> Stamp {
        (len, Some(SystemTime::UNIX_EPOCH + Duration::from_secs(len)))
    }

    fn poll(entries: &[(&str, u64)]) -> HashMap<PathBuf, Stamp> {
        entries
            .iter()
            .map(|(name, len)| (PathBuf::from(name), stamp(*len)))
            .collect()
    }

    #[test]
    fn test_transfer_ids_count_up_from_one() {
        let ids = TransferIds::new();
        assert_eq!(ids.next(), 1);
        assert_eq!(ids.next(), 2);
    }

    #[test]
    fn test_outbox_waits_for_a_file_to_settle() {
        let mut tracker = OutboxTracker::default();
        assert_eq!(tracker.ready(poll(&[("a", 1)])), NONE, "first sight");
        assert_eq!(tracker.ready(poll(&[("a", 2)])), NONE, "still growing");
        assert_eq!(tracker.ready(poll(&[("a", 2)])), [PathBuf::from("a")]);
    }

    #[test]
    fn test_outbox_does_not_retry_a_failed_file_until_it_changes() {
        let mut tracker = OutboxTracker::default();
        let _ = tracker.ready(poll(&[("a", 1)]));
        assert_eq!(tracker.ready(poll(&[("a", 1)])), [PathBuf::from("a")]);
        tracker.failed(Path::new("a"));
        assert_eq!(tracker.ready(poll(&[("a", 1)])), NONE);
        assert_eq!(tracker.ready(poll(&[("a", 3)])), NONE);
        assert_eq!(tracker.ready(poll(&[("a", 3)])), [PathBuf::from("a")]);
    }

    #[tokio::test]
    async fn test_scan_skips_hidden_files_folders_and_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), b"abc").unwrap();
        std::fs::write(dir.path().join(".hidden"), b"x").unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        std::fs::write(dir.path().join("sub").join("b.txt"), b"x").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.path().join("a.txt"), dir.path().join("link")).unwrap();

        let found = scan_outbox(dir.path()).await.unwrap();
        let names: Vec<_> = found.keys().collect();
        assert_eq!(names, [&dir.path().join("a.txt")]);
        assert_eq!(found[&dir.path().join("a.txt")].0, 3);
    }

    #[tokio::test]
    async fn test_move_to_sent_keeps_earlier_files() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, b"one").unwrap();
        let first = move_to_sent(dir.path(), &file).await.unwrap();
        std::fs::write(&file, b"two").unwrap();
        let second = move_to_sent(dir.path(), &file).await.unwrap();
        assert_eq!(first, dir.path().join("sent").join("a.txt"));
        assert_eq!(second, dir.path().join("sent").join("a (1).txt"));
        assert_eq!(std::fs::read(first).unwrap(), b"one");
        assert_eq!(std::fs::read(second).unwrap(), b"two");
        assert!(!file.exists());
    }
}
