//! Timing of captured frames: their timestamps, and holding them to the rate
//! the viewer can show.
//!
//! On macOS `ScreenCaptureKit` stamps each frame and paces itself to the
//! `minimumFrameInterval` it is given. On Linux neither the portal's `PipeWire`
//! stream nor the test pattern does that for us, so both sources stamp their
//! frames here and drop the ones that come too soon after the last.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// Nanoseconds on `CLOCK_MONOTONIC`.
///
/// This is the clock `PipeWire` and the compositors time their buffers with,
/// and like the host time `ScreenCaptureKit` stamps frames with on macOS, it
/// never jumps when the wall clock is set.
#[must_use]
pub fn monotonic_ns() -> i64 {
    nix::time::clock_gettime(nix::time::ClockId::CLOCK_MONOTONIC).map_or(0, |now| {
        i64::try_from(Duration::from(now).as_nanos()).unwrap_or(i64::MAX)
    })
}

/// The shortest time between two frames handed to the encoder, shared between
/// the capture pipeline, which sets it, and the thread that produces frames.
#[derive(Debug, Clone, Default)]
pub struct FrameInterval(Arc<AtomicU64>);

impl FrameInterval {
    /// An interval of `interval`.
    #[must_use]
    pub fn new(interval: Duration) -> Self {
        let shared = Self::default();
        shared.set(interval);
        shared
    }

    /// The current interval. Zero means no limit.
    #[must_use]
    pub fn get(&self) -> Duration {
        Duration::from_nanos(self.0.load(Ordering::Relaxed))
    }

    /// Changes the interval; the producing thread picks it up with its next frame.
    pub fn set(&self, interval: Duration) {
        let nanos = u64::try_from(interval.as_nanos()).unwrap_or(u64::MAX);
        self.0.store(nanos, Ordering::Relaxed);
    }

    /// The interval for `fps` frames a second (no limit for 0).
    #[must_use]
    pub fn for_fps(fps: u32) -> Duration {
        if fps == 0 {
            Duration::ZERO
        } else {
            Duration::from_secs(1) / fps
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn test_interval_is_shared_between_handles() {
        let interval = FrameInterval::new(ms(16));
        let producer = interval.clone();
        interval.set(ms(33));
        assert_eq!(producer.get(), ms(33));
        assert_eq!(FrameInterval::for_fps(0), Duration::ZERO);
        assert_eq!(FrameInterval::for_fps(50), ms(20));
    }

    #[test]
    fn test_monotonic_clock_moves_forward() {
        let a = monotonic_ns();
        std::thread::sleep(ms(2));
        let b = monotonic_ns();
        assert!(a > 0);
        assert!(b - a >= 2_000_000, "{a} -> {b}");
    }
}
