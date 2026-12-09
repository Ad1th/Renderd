//! The sync rules, apart from any real clipboard.
//!
//! Echo suppression: the engine remembers a hash of what the peer already
//! has (what it last sent, or last applied from the peer) and a hash of what
//! it last saw on this computer's clipboard. A poll sends only content that
//! is new here and that the peer does not already have, so applying the
//! peer's update never sends it straight back.

use renderd_proto::generated::renderd::ClipboardUpdate;

use crate::content::{ClipContent, Rejected};

/// A clipboard the engine can read and write.
pub trait ClipboardBackend {
    /// What is on the clipboard now, or `None` when it is empty, holds
    /// nothing Renderd syncs, or cannot be read. With `include_image` false,
    /// only text is read (images are costly to read on some systems).
    fn read(&mut self, include_image: bool) -> Option<ClipContent>;

    /// Puts `content` on the clipboard.
    ///
    /// # Errors
    /// A description of why the clipboard could not be set.
    fn write(&mut self, content: &ClipContent) -> Result<(), String>;
}

/// What became of an update from the peer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplyOutcome {
    /// The content is now on this computer's clipboard.
    Applied,
    /// This computer's clipboard already held the content.
    Unchanged,
    /// The update's `seq` was not newer than the last one; it was dropped.
    Stale {
        /// The update's `seq`.
        seq: u64,
        /// The newest `seq` seen before it.
        last: u64,
    },
    /// The content broke a limit or could not be decoded; it was dropped.
    Rejected(Rejected),
    /// The clipboard could not be set.
    WriteFailed(String),
}

/// Clipboard sync state for one session, one side.
#[derive(Debug)]
pub struct SyncEngine {
    limit: usize,
    next_seq: u64,
    last_remote_seq: Option<u64>,
    last_seen: Option<u64>,
    peer_has: Option<u64>,
}

impl SyncEngine {
    /// An engine that sends and takes at most `limit` bytes per update (see
    /// [`crate::content::wire_limit`]).
    #[must_use]
    pub const fn new(limit: usize) -> Self {
        Self {
            limit,
            next_seq: 1,
            last_remote_seq: None,
            last_seen: None,
            peer_has: None,
        }
    }

    /// Notes what is on the clipboard when the session starts, without
    /// sending it. Only changes made during the session are synced.
    pub fn prime(&mut self, backend: &mut impl ClipboardBackend) {
        self.last_seen = backend.read(true).map(|c| c.digest());
    }

    /// Reads the clipboard and returns an update for the peer if it changed
    /// since the last poll and the peer does not already have it.
    pub fn poll(
        &mut self,
        backend: &mut impl ClipboardBackend,
        include_image: bool,
    ) -> Option<ClipboardUpdate> {
        let content = backend.read(include_image)?;
        let digest = content.digest();
        if self.last_seen == Some(digest) {
            return None;
        }
        self.last_seen = Some(digest);
        if self.peer_has == Some(digest) {
            return None;
        }
        match content.to_wire(self.limit) {
            Ok(wire) => {
                let seq = self.next_seq;
                self.next_seq += 1;
                self.peer_has = Some(digest);
                tracing::debug!(seq, ?content, "Sending clipboard change to the peer");
                Some(ClipboardUpdate {
                    seq,
                    content: Some(wire),
                })
            }
            Err(reason) => {
                tracing::debug!(?content, %reason, "Not syncing clipboard change");
                None
            }
        }
    }

    /// Forgets the last poll's change, so the next poll offers it again.
    /// Call it when the update from [`Self::poll`] could not be queued.
    pub const fn unsend(&mut self) {
        self.last_seen = None;
        self.peer_has = None;
    }

    /// Applies an update from the peer to `backend`.
    pub fn apply(
        &mut self,
        update: ClipboardUpdate,
        backend: &mut impl ClipboardBackend,
    ) -> ApplyOutcome {
        if let Some(last) = self.last_remote_seq {
            if update.seq <= last {
                return ApplyOutcome::Stale {
                    seq: update.seq,
                    last,
                };
            }
        }
        self.last_remote_seq = Some(update.seq);

        let content = match ClipContent::from_wire(update.content, self.limit) {
            Ok(content) => content,
            Err(reason) => return ApplyOutcome::Rejected(reason),
        };
        let digest = content.digest();
        self.peer_has = Some(digest);
        if self.last_seen == Some(digest) {
            return ApplyOutcome::Unchanged;
        }
        if let Err(e) = backend.write(&content) {
            return ApplyOutcome::WriteFailed(e);
        }
        // Some systems change content as they store it (line endings, image
        // formats). Remember what the clipboard holds now, so the next poll
        // does not take that for a local change and echo it back.
        self.last_seen = Some(
            backend
                .read(matches!(content, ClipContent::Image { .. }))
                .map_or(digest, |c| c.digest()),
        );
        ApplyOutcome::Applied
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::content::MAX_WIRE_BYTES;
    use renderd_proto::generated::renderd::clipboard_update::Content;

    /// An in-memory clipboard. `normalize` changes text as it is stored, as
    /// Windows does with line endings.
    #[derive(Default)]
    pub struct FakeClipboard {
        pub content: Option<ClipContent>,
        pub writes: usize,
        pub normalize: bool,
        pub fail_writes: bool,
    }

    impl ClipboardBackend for FakeClipboard {
        fn read(&mut self, include_image: bool) -> Option<ClipContent> {
            match &self.content {
                Some(ClipContent::Image { .. }) if !include_image => None,
                other => other.clone(),
            }
        }

        fn write(&mut self, content: &ClipContent) -> Result<(), String> {
            if self.fail_writes {
                return Err("no clipboard".to_string());
            }
            self.writes += 1;
            self.content = Some(match content {
                ClipContent::Text(t) if self.normalize => {
                    ClipContent::Text(t.replace('\n', "\r\n"))
                }
                other => other.clone(),
            });
            Ok(())
        }
    }

    fn text(s: &str) -> ClipContent {
        ClipContent::Text(s.to_string())
    }

    fn update(seq: u64, s: &str) -> ClipboardUpdate {
        ClipboardUpdate {
            seq,
            content: Some(Content::Text(s.to_string())),
        }
    }

    fn sent_text(update: &ClipboardUpdate) -> &str {
        match &update.content {
            Some(Content::Text(t)) => t,
            other => panic!("expected text, got {other:?}"),
        }
    }

    #[test]
    fn test_existing_clipboard_is_not_sent_at_start() {
        let mut clip = FakeClipboard {
            content: Some(text("before")),
            ..FakeClipboard::default()
        };
        let mut engine = SyncEngine::new(MAX_WIRE_BYTES);
        engine.prime(&mut clip);
        assert!(engine.poll(&mut clip, true).is_none());
    }

    #[test]
    fn test_local_change_is_sent_once_with_growing_seq() {
        let mut clip = FakeClipboard::default();
        let mut engine = SyncEngine::new(MAX_WIRE_BYTES);
        engine.prime(&mut clip);

        clip.content = Some(text("one"));
        let first = engine.poll(&mut clip, false).unwrap();
        assert_eq!((first.seq, sent_text(&first)), (1, "one"));
        assert!(engine.poll(&mut clip, true).is_none(), "no change, no send");

        clip.content = Some(text("two"));
        let second = engine.poll(&mut clip, false).unwrap();
        assert_eq!((second.seq, sent_text(&second)), (2, "two"));
    }

    #[test]
    fn test_applied_update_is_not_echoed() {
        let mut clip = FakeClipboard::default();
        let mut engine = SyncEngine::new(MAX_WIRE_BYTES);
        engine.prime(&mut clip);

        assert_eq!(
            engine.apply(update(1, "from peer"), &mut clip),
            ApplyOutcome::Applied
        );
        assert_eq!(clip.content, Some(text("from peer")));
        assert!(engine.poll(&mut clip, true).is_none());
    }

    #[test]
    fn test_normalized_apply_is_not_echoed() {
        let mut clip = FakeClipboard {
            normalize: true,
            ..FakeClipboard::default()
        };
        let mut engine = SyncEngine::new(MAX_WIRE_BYTES);
        engine.prime(&mut clip);
        assert_eq!(
            engine.apply(update(1, "a\nb"), &mut clip),
            ApplyOutcome::Applied
        );
        assert_eq!(clip.content, Some(text("a\r\nb")));
        assert!(engine.poll(&mut clip, true).is_none());
    }

    #[test]
    fn test_copying_back_what_was_replaced_is_sent() {
        let mut clip = FakeClipboard::default();
        let mut engine = SyncEngine::new(MAX_WIRE_BYTES);
        engine.prime(&mut clip);

        clip.content = Some(text("A"));
        assert!(engine.poll(&mut clip, false).is_some());
        engine.apply(update(1, "B"), &mut clip);
        // The user copies A again: the peer has B now, so A must go.
        clip.content = Some(text("A"));
        let again = engine.poll(&mut clip, false).unwrap();
        assert_eq!(sent_text(&again), "A");
    }

    #[test]
    fn test_two_engines_settle_without_a_loop() {
        let (mut host_clip, mut viewer_clip) = (FakeClipboard::default(), FakeClipboard::default());
        let (mut host, mut viewer) = (
            SyncEngine::new(MAX_WIRE_BYTES),
            SyncEngine::new(MAX_WIRE_BYTES),
        );
        host.prime(&mut host_clip);
        viewer.prime(&mut viewer_clip);

        viewer_clip.content = Some(text("copied on the viewer"));
        let to_host = viewer.poll(&mut viewer_clip, true).unwrap();
        assert_eq!(host.apply(to_host, &mut host_clip), ApplyOutcome::Applied);
        for _ in 0..5 {
            assert!(host.poll(&mut host_clip, true).is_none());
            assert!(viewer.poll(&mut viewer_clip, true).is_none());
        }
        assert_eq!(host_clip.content, viewer_clip.content);
    }

    #[test]
    fn test_stale_and_repeated_seq_are_dropped() {
        let mut clip = FakeClipboard::default();
        let mut engine = SyncEngine::new(MAX_WIRE_BYTES);
        assert_eq!(
            engine.apply(update(5, "new"), &mut clip),
            ApplyOutcome::Applied
        );
        assert_eq!(
            engine.apply(update(5, "again"), &mut clip),
            ApplyOutcome::Stale { seq: 5, last: 5 }
        );
        assert_eq!(
            engine.apply(update(3, "old"), &mut clip),
            ApplyOutcome::Stale { seq: 3, last: 5 }
        );
        assert_eq!(clip.content, Some(text("new")));
        assert_eq!(
            engine.apply(update(6, "newer"), &mut clip),
            ApplyOutcome::Applied
        );
    }

    #[test]
    fn test_same_content_is_not_written_again() {
        let mut clip = FakeClipboard {
            content: Some(text("same")),
            ..FakeClipboard::default()
        };
        let mut engine = SyncEngine::new(MAX_WIRE_BYTES);
        engine.prime(&mut clip);
        assert_eq!(
            engine.apply(update(1, "same"), &mut clip),
            ApplyOutcome::Unchanged
        );
        assert_eq!(clip.writes, 0);
    }

    #[test]
    fn test_size_caps_both_ways() {
        let mut clip = FakeClipboard::default();
        let mut engine = SyncEngine::new(4);
        engine.prime(&mut clip);

        clip.content = Some(text("12345"));
        assert!(engine.poll(&mut clip, true).is_none(), "over the cap");
        clip.content = Some(text("1234"));
        assert!(engine.poll(&mut clip, true).is_some());

        assert!(matches!(
            engine.apply(update(1, "too long"), &mut clip),
            ApplyOutcome::Rejected(Rejected::TooLarge { bytes: 8, limit: 4 })
        ));
        assert_eq!(clip.content, Some(text("1234")));
    }

    #[test]
    fn test_unsend_offers_the_change_again() {
        let mut clip = FakeClipboard::default();
        let mut engine = SyncEngine::new(MAX_WIRE_BYTES);
        engine.prime(&mut clip);
        clip.content = Some(text("x"));
        assert_eq!(engine.poll(&mut clip, true).unwrap().seq, 1);
        engine.unsend();
        assert_eq!(engine.poll(&mut clip, true).unwrap().seq, 2);
    }

    #[test]
    fn test_images_wait_for_an_image_poll() {
        let mut clip = FakeClipboard::default();
        let mut engine = SyncEngine::new(MAX_WIRE_BYTES);
        engine.prime(&mut clip);
        clip.content = Some(ClipContent::Image {
            width: 2,
            height: 2,
            rgba: vec![200; 16],
        });
        assert!(engine.poll(&mut clip, false).is_none());
        let sent = engine.poll(&mut clip, true).unwrap();
        assert!(matches!(sent.content, Some(Content::Image(_))));
    }

    #[test]
    fn test_write_failure_is_reported() {
        let mut clip = FakeClipboard {
            fail_writes: true,
            ..FakeClipboard::default()
        };
        let mut engine = SyncEngine::new(MAX_WIRE_BYTES);
        assert!(matches!(
            engine.apply(update(1, "x"), &mut clip),
            ApplyOutcome::WriteFailed(_)
        ));
    }
}
