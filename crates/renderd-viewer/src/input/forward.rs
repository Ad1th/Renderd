//! Turns local window input into [`InputEvent`]s for the host.
//!
//! # Channel
//!
//! Events go from the UI thread to the Stream 0 writer task through one
//! unbounded channel, so their order is kept: a button press can never pass
//! the pointer move before it. Pointer moves alone are capped at
//! [`MAX_QUEUED_MOVES`] waiting in the channel; past that a move is dropped,
//! since a newer one follows. Buttons, keys, scrolls and `ReleaseAll` are
//! never dropped, and sending never blocks the UI thread.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use renderd_proto::generated::renderd::{input_event::Event, InputEvent};
use tokio::sync::mpsc;

/// The most pointer moves that may wait in the channel at once.
pub const MAX_QUEUED_MOVES: usize = 512;

/// Creates a linked [`InputSink`] (UI thread) and [`InputSource`] (writer task).
#[must_use]
pub fn input_channel() -> (InputSink, InputSource) {
    let (tx, rx) = mpsc::unbounded_channel();
    let queued_moves = Arc::new(AtomicUsize::new(0));
    (
        InputSink {
            tx,
            queued_moves: queued_moves.clone(),
        },
        InputSource { rx, queued_moves },
    )
}

/// The UI thread's end of the input channel.
#[derive(Clone, Debug)]
pub struct InputSink {
    tx: mpsc::UnboundedSender<InputEvent>,
    queued_moves: Arc<AtomicUsize>,
}

impl InputSink {
    /// Queues `event`. A pointer move is dropped when [`MAX_QUEUED_MOVES`]
    /// are already waiting. Returns `false` when the event was not queued.
    #[must_use = "a dropped move or a closed channel is reported here"]
    pub fn send(&self, event: InputEvent) -> bool {
        let is_move = matches!(event.event, Some(Event::PointerMove(_)));
        if is_move && self.queued_moves.fetch_add(1, Ordering::AcqRel) >= MAX_QUEUED_MOVES {
            self.queued_moves.fetch_sub(1, Ordering::AcqRel);
            return false;
        }
        if self.tx.send(event).is_err() {
            if is_move {
                self.queued_moves.fetch_sub(1, Ordering::AcqRel);
            }
            return false;
        }
        true
    }

    /// Whether both ends belong to the same channel.
    #[must_use]
    pub fn same_channel(&self, other: &Self) -> bool {
        self.tx.same_channel(&other.tx)
    }

    /// Whether the writer task has gone.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.tx.is_closed()
    }
}

/// The writer task's end of the input channel.
#[derive(Debug)]
pub struct InputSource {
    rx: mpsc::UnboundedReceiver<InputEvent>,
    queued_moves: Arc<AtomicUsize>,
}

impl InputSource {
    /// The next event, or `None` once every [`InputSink`] is gone.
    pub async fn recv(&mut self) -> Option<InputEvent> {
        let event = self.rx.recv().await?;
        self.taken(&event);
        Some(event)
    }

    /// The next event if one is waiting.
    pub fn try_recv(&mut self) -> Option<InputEvent> {
        let event = self.rx.try_recv().ok()?;
        self.taken(&event);
        Some(event)
    }

    fn taken(&self, event: &InputEvent) {
        if matches!(event.event, Some(Event::PointerMove(_))) {
            self.queued_moves.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use renderd_proto::generated::renderd::{KeyEvent, PointerMove};

    fn pointer(x: f32) -> InputEvent {
        InputEvent {
            event: Some(Event::PointerMove(PointerMove { x, y: 0.5 })),
        }
    }

    fn key(usage: u32) -> InputEvent {
        InputEvent {
            event: Some(Event::Key(KeyEvent {
                usage,
                pressed: true,
            })),
        }
    }

    #[test]
    fn moves_are_capped_but_keys_are_not() {
        let (sink, mut source) = input_channel();
        for _ in 0..MAX_QUEUED_MOVES {
            assert!(sink.send(pointer(0.1)));
        }
        assert!(!sink.send(pointer(0.2)), "a move past the cap is dropped");
        assert!(sink.send(key(4)), "a key is never dropped");
        assert_eq!(source.try_recv(), Some(pointer(0.1)));
        assert!(sink.send(pointer(0.3)), "taking a move frees a slot");
    }

    #[test]
    fn order_is_kept_across_kinds() {
        let (sink, mut source) = input_channel();
        assert!(sink.send(pointer(0.1)));
        assert!(sink.send(key(4)));
        assert!(sink.send(pointer(0.2)));
        assert_eq!(source.try_recv(), Some(pointer(0.1)));
        assert_eq!(source.try_recv(), Some(key(4)));
        assert_eq!(source.try_recv(), Some(pointer(0.2)));
        assert_eq!(source.try_recv(), None);
    }

    #[test]
    fn send_fails_once_the_source_is_gone() {
        let (sink, source) = input_channel();
        drop(source);
        assert!(sink.is_closed());
        assert!(!sink.send(key(4)));
        assert!(!sink.send(pointer(0.1)));
    }
}
