//! Rate limit for pointer moves.
//!
//! A gaming mouse reports 1000 moves a second or more. The host only needs
//! the newest position, so the viewer keeps the latest pending move and sends
//! it at most once every [`MIN_INTERVAL`].

use std::time::{Duration, Instant};

/// Shortest time between two pointer moves sent to the host (250 Hz).
pub const MIN_INTERVAL: Duration = Duration::from_millis(4);

/// Holds the latest pointer move not yet sent and decides when it is due.
#[derive(Debug, Default, Clone)]
pub struct PointerCoalescer {
    pending: Option<(f32, f32)>,
    pending_since: Option<Instant>,
    last_sent: Option<Instant>,
}

impl PointerCoalescer {
    /// Creates an empty coalescer.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Records a move to normalized `(x, y)` at `now`. Replaces any pending
    /// move, which then is never sent.
    pub fn push(&mut self, x: f32, y: f32, now: Instant) {
        if self.pending.is_none() {
            self.pending_since = Some(now);
        }
        self.pending = Some((x, y));
    }

    /// Returns the pending move if at least [`MIN_INTERVAL`] has passed since
    /// the last one was sent, and marks it sent at `now`.
    pub fn take_due(&mut self, now: Instant) -> Option<(f32, f32)> {
        self.pending?;
        if let Some(last) = self.last_sent {
            if now.saturating_duration_since(last) < MIN_INTERVAL {
                return None;
            }
        }
        self.last_sent = Some(now);
        self.pending_since = None;
        self.pending.take()
    }

    /// When the pending move becomes due, for `ControlFlow::WaitUntil`.
    /// `None` when nothing is pending.
    #[must_use]
    pub fn deadline(&self) -> Option<Instant> {
        let since = self.pending_since?;
        Some(
            self.last_sent
                .map_or(since, |last| since.max(last + MIN_INTERVAL)),
        )
    }

    /// Returns the pending move now, whatever the interval. Call it before
    /// sending a button event so the host clicks where the cursor is.
    ///
    /// The flushed move does not restart the interval: the next move may go
    /// out as soon as it would have anyway.
    pub fn flush(&mut self) -> Option<(f32, f32)> {
        self.pending_since = None;
        self.pending.take()
    }

    /// Drops any pending move and forgets the last send, for example when
    /// the session restarts.
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn test_first_move_is_due_at_once() {
        let t0 = Instant::now();
        let mut c = PointerCoalescer::new();
        assert_eq!(c.take_due(t0), None);
        c.push(0.1, 0.2, t0);
        assert_eq!(c.take_due(t0), Some((0.1, 0.2)));
        assert_eq!(c.take_due(t0 + ms(10)), None);
    }

    #[test]
    fn test_moves_inside_the_interval_coalesce_to_the_latest() {
        let t0 = Instant::now();
        let mut c = PointerCoalescer::new();
        c.push(0.0, 0.0, t0);
        assert_eq!(c.take_due(t0), Some((0.0, 0.0)));
        c.push(0.1, 0.1, t0 + ms(1));
        c.push(0.2, 0.2, t0 + ms(2));
        assert_eq!(c.take_due(t0 + ms(3)), None);
        c.push(0.3, 0.3, t0 + ms(3));
        assert_eq!(c.take_due(t0 + ms(4)), Some((0.3, 0.3)));
        assert_eq!(c.take_due(t0 + ms(9)), None);
    }

    #[test]
    fn test_a_move_after_idle_is_sent_without_delay() {
        let t0 = Instant::now();
        let mut c = PointerCoalescer::new();
        c.push(0.5, 0.5, t0);
        assert!(c.take_due(t0).is_some());
        c.push(0.6, 0.6, t0 + ms(500));
        assert_eq!(c.take_due(t0 + ms(500)), Some((0.6, 0.6)));
    }

    #[test]
    fn test_flush_returns_the_pending_move_early() {
        let t0 = Instant::now();
        let mut c = PointerCoalescer::new();
        c.push(0.1, 0.1, t0);
        assert!(c.take_due(t0).is_some());
        c.push(0.7, 0.8, t0 + ms(1));
        assert_eq!(c.flush(), Some((0.7, 0.8)));
        assert_eq!(c.flush(), None);
        assert_eq!(c.take_due(t0 + ms(10)), None);
    }

    #[test]
    fn test_flush_with_nothing_pending() {
        let mut c = PointerCoalescer::new();
        assert_eq!(c.flush(), None);
    }

    #[test]
    fn test_deadline_tracks_the_interval() {
        let t0 = Instant::now();
        let mut c = PointerCoalescer::new();
        assert_eq!(c.deadline(), None);
        c.push(0.1, 0.1, t0);
        assert_eq!(c.deadline(), Some(t0));
        assert!(c.take_due(t0).is_some());
        assert_eq!(c.deadline(), None);
        c.push(0.2, 0.2, t0 + ms(1));
        c.push(0.3, 0.3, t0 + ms(2));
        assert_eq!(c.deadline(), Some(t0 + MIN_INTERVAL));
        assert_eq!(c.take_due(c.deadline().unwrap()), Some((0.3, 0.3)));
        c.push(0.4, 0.4, t0 + ms(50));
        assert_eq!(c.deadline(), Some(t0 + ms(50)));
        assert!(c.flush().is_some());
        assert_eq!(c.deadline(), None);
    }

    #[test]
    fn test_reset_drops_the_pending_move_and_the_interval() {
        let t0 = Instant::now();
        let mut c = PointerCoalescer::new();
        c.push(0.1, 0.1, t0);
        assert!(c.take_due(t0).is_some());
        c.push(0.2, 0.2, t0 + ms(1));
        c.reset();
        assert_eq!(c.flush(), None);
        c.push(0.3, 0.3, t0 + ms(2));
        assert_eq!(c.take_due(t0 + ms(2)), Some((0.3, 0.3)));
    }
}
