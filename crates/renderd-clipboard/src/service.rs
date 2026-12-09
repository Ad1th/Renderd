//! The clipboard thread, and the system clipboard behind it.
//!
//! The system clipboard handle cannot move between threads on every
//! platform, so one thread opens it, owns it, and drops it. The session talks
//! to that thread through channels and never waits on it.

use std::sync::mpsc::{self, RecvTimeoutError, SyncSender, TrySendError};
use std::time::{Duration, Instant};

use renderd_proto::generated::renderd::{envelope::Payload, ClipboardUpdate, Envelope};

use crate::content::{wire_limit, ClipContent};
use crate::engine::{ApplyOutcome, ClipboardBackend, SyncEngine};

/// How often the clipboard is checked for text.
pub const POLL_INTERVAL: Duration = Duration::from_millis(300);

/// Images are checked on every this-many text checks (about once a second),
/// since reading one means decoding it.
const IMAGE_POLL_EVERY: u32 = 3;

/// Updates from the peer that may wait for the clipboard thread. More are
/// dropped; only the newest clipboard matters.
const INBOX_CAPACITY: usize = 16;

enum Command {
    Apply(ClipboardUpdate),
    Stop,
}

/// Clipboard sync for one session. Dropping it stops the sync.
#[derive(Debug)]
pub struct ClipboardSync {
    commands: SyncSender<Command>,
}

impl ClipboardSync {
    /// Starts syncing this computer's clipboard. Changes go to `outbound` as
    /// `ClipboardUpdate` envelopes for Stream 0; at most `max_bytes` bytes
    /// (and never more than [`crate::MAX_WIRE_BYTES`]) go in or out per update.
    ///
    /// If the clipboard cannot be opened (for example, no display), the
    /// thread logs a warning and exits; the session goes on without sync.
    /// Returns `None` only if the thread could not start.
    #[must_use]
    pub fn start(max_bytes: u64, outbound: tokio::sync::mpsc::Sender<Envelope>) -> Option<Self> {
        Self::start_with(
            wire_limit(max_bytes),
            outbound,
            POLL_INTERVAL,
            SystemClipboard::open,
        )
    }

    /// [`Self::start`] with any clipboard: `open` runs on the clipboard
    /// thread and makes the backend there.
    #[must_use]
    pub fn start_with<B, F>(
        limit: usize,
        outbound: tokio::sync::mpsc::Sender<Envelope>,
        poll_interval: Duration,
        open: F,
    ) -> Option<Self>
    where
        B: ClipboardBackend,
        F: FnOnce() -> Result<B, String> + Send + 'static,
    {
        let (commands, inbox) = mpsc::sync_channel(INBOX_CAPACITY);
        let spawned = std::thread::Builder::new()
            .name("renderd-clipboard".to_string())
            .spawn(move || match open() {
                Ok(mut backend) => {
                    tracing::info!("Clipboard sync on");
                    run(&mut backend, limit, &outbound, &inbox, poll_interval);
                    tracing::debug!("Clipboard sync stopped");
                }
                Err(e) => {
                    tracing::warn!("Clipboard sync is off: cannot open the clipboard ({e})");
                }
            });
        match spawned {
            Ok(_) => Some(Self { commands }),
            Err(e) => {
                tracing::warn!("Clipboard sync is off: cannot start its thread ({e})");
                None
            }
        }
    }

    /// Hands an update from the peer to the clipboard thread. Never blocks;
    /// if updates pile up, this one is dropped.
    pub fn apply(&self, update: ClipboardUpdate) {
        match self.commands.try_send(Command::Apply(update)) {
            Ok(()) | Err(TrySendError::Disconnected(_)) => {}
            Err(TrySendError::Full(_)) => {
                tracing::debug!(
                    "Clipboard updates are arriving faster than they apply; dropping one"
                );
            }
        }
    }
}

impl Drop for ClipboardSync {
    fn drop(&mut self) {
        // If the queue is full the thread still stops: dropping the sender
        // disconnects it once the queue drains.
        let _ = self.commands.try_send(Command::Stop);
    }
}

/// The clipboard thread's loop: apply what the peer sends, and poll for
/// local changes, until told to stop or the session's writer goes away.
fn run<B: ClipboardBackend>(
    backend: &mut B,
    limit: usize,
    outbound: &tokio::sync::mpsc::Sender<Envelope>,
    inbox: &mpsc::Receiver<Command>,
    poll_interval: Duration,
) {
    let mut engine = SyncEngine::new(limit);
    engine.prime(backend);
    let mut next_poll = Instant::now() + poll_interval;
    let mut polls: u32 = 0;
    loop {
        match inbox.recv_timeout(next_poll.saturating_duration_since(Instant::now())) {
            Ok(Command::Apply(update)) => {
                let seq = update.seq;
                match engine.apply(update, backend) {
                    ApplyOutcome::Applied => {
                        tracing::debug!(seq, "Applied the peer's clipboard");
                    }
                    ApplyOutcome::Unchanged => {}
                    ApplyOutcome::Stale { seq, last } => {
                        tracing::debug!(seq, last, "Dropping an old clipboard update");
                    }
                    ApplyOutcome::Rejected(reason) => {
                        tracing::debug!(seq, %reason, "Dropping the peer's clipboard update");
                    }
                    ApplyOutcome::WriteFailed(e) => {
                        tracing::warn!(seq, "Could not set the clipboard: {e}");
                    }
                }
            }
            Ok(Command::Stop) | Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => {}
        }
        if Instant::now() < next_poll {
            continue;
        }
        next_poll = Instant::now() + poll_interval;
        polls = polls.wrapping_add(1);
        let Some(update) = engine.poll(backend, polls % IMAGE_POLL_EVERY == 0) else {
            continue;
        };
        let envelope = Envelope {
            payload: Some(Payload::Clipboard(update)),
        };
        match outbound.try_send(envelope) {
            Ok(()) => {}
            // Stream 0 is busy; offer the change again on the next poll.
            Err(tokio::sync::mpsc::error::TrySendError::Full(_)) => engine.unsend(),
            Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => return,
        }
    }
}

/// This computer's clipboard.
struct SystemClipboard(arboard::Clipboard);

impl SystemClipboard {
    fn open() -> Result<Self, String> {
        arboard::Clipboard::new()
            .map(Self)
            .map_err(|e| e.to_string())
    }
}

impl ClipboardBackend for SystemClipboard {
    fn read(&mut self, include_image: bool) -> Option<ClipContent> {
        match self.0.get_text() {
            Ok(text) if !text.is_empty() => return Some(ClipContent::Text(text)),
            Ok(_) | Err(arboard::Error::ContentNotAvailable) => {}
            Err(e) => tracing::trace!("Clipboard text read failed: {e}"),
        }
        if !include_image {
            return None;
        }
        match self.0.get_image() {
            Ok(image) => Some(ClipContent::Image {
                width: u32::try_from(image.width).ok()?,
                height: u32::try_from(image.height).ok()?,
                rgba: image.bytes.into_owned(),
            }),
            Err(arboard::Error::ContentNotAvailable) => None,
            Err(e) => {
                tracing::trace!("Clipboard image read failed: {e}");
                None
            }
        }
    }

    fn write(&mut self, content: &ClipContent) -> Result<(), String> {
        match content {
            ClipContent::Text(text) => self.0.set_text(text.as_str()),
            ClipContent::Image {
                width,
                height,
                rgba,
            } => self.0.set_image(arboard::ImageData {
                width: *width as usize,
                height: *height as usize,
                bytes: std::borrow::Cow::Borrowed(rgba),
            }),
        }
        .map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::content::MAX_WIRE_BYTES;
    use crate::engine::tests::FakeClipboard;
    use renderd_proto::generated::renderd::clipboard_update::Content;

    struct Shared(Arc<Mutex<FakeClipboard>>);

    impl ClipboardBackend for Shared {
        fn read(&mut self, include_image: bool) -> Option<ClipContent> {
            self.0.lock().unwrap().read(include_image)
        }
        fn write(&mut self, content: &ClipContent) -> Result<(), String> {
            self.0.lock().unwrap().write(content)
        }
    }

    const FAST: Duration = Duration::from_millis(5);
    const WAIT: Duration = Duration::from_secs(5);

    #[tokio::test]
    async fn test_sync_sends_changes_and_applies_the_peer() {
        let clip = Arc::new(Mutex::new(FakeClipboard::default()));
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        let for_thread = Arc::clone(&clip);
        let sync =
            ClipboardSync::start_with(MAX_WIRE_BYTES, tx, FAST, move || Ok(Shared(for_thread)))
                .unwrap();

        // Let the thread prime on the empty clipboard first.
        tokio::time::sleep(Duration::from_millis(50)).await;
        clip.lock().unwrap().content = Some(ClipContent::Text("local".to_string()));
        let env = tokio::time::timeout(WAIT, rx.recv())
            .await
            .unwrap()
            .unwrap();
        let Some(Payload::Clipboard(update)) = env.payload else {
            panic!("expected a clipboard update");
        };
        assert_eq!(update.seq, 1);
        assert_eq!(update.content, Some(Content::Text("local".to_string())));

        sync.apply(ClipboardUpdate {
            seq: 1,
            content: Some(Content::Text("remote".to_string())),
        });
        tokio::time::timeout(WAIT, async {
            while clip.lock().unwrap().content != Some(ClipContent::Text("remote".to_string())) {
                tokio::time::sleep(FAST).await;
            }
        })
        .await
        .unwrap();
        // No echo of what was just applied.
        assert!(tokio::time::timeout(Duration::from_millis(100), rx.recv())
            .await
            .is_err());

        // Dropping the sync stops the thread, which lets go of the sender.
        drop(sync);
        assert!(tokio::time::timeout(WAIT, rx.recv())
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn test_clipboard_that_cannot_open_turns_sync_off() {
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        let sync = ClipboardSync::start_with(MAX_WIRE_BYTES, tx, FAST, || {
            Err::<Shared, _>("no display".to_string())
        })
        .unwrap();
        assert!(tokio::time::timeout(WAIT, rx.recv())
            .await
            .unwrap()
            .is_none());
        // Updates after that are dropped quietly.
        sync.apply(ClipboardUpdate::default());
    }
}
