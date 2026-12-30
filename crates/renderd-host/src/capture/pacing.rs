//! Timing of captured frames: their timestamps, and holding them to the rate
//! the viewer can show.
//!
//! On macOS `ScreenCaptureKit` stamps each frame and paces itself to the
//! `minimumFrameInterval` it is given. On Linux neither the portal's `PipeWire`
//! stream nor the test pattern does that for us, and on Windows Graphics
//! Capture sends a frame whenever the screen changes, so those sources stamp
//! their frames here and drop the ones that come too soon after the last.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Nanoseconds on `CLOCK_MONOTONIC`.
///
/// This is the clock `PipeWire` and the compositors time their buffers with,
/// and like the host time `ScreenCaptureKit` stamps frames with on macOS, it
/// never jumps when the wall clock is set.
#[cfg(target_os = "linux")]
#[must_use]
pub fn monotonic_ns() -> i64 {
    nix::time::clock_gettime(nix::time::ClockId::CLOCK_MONOTONIC).map_or(0, |now| {
        i64::try_from(Duration::from(now).as_nanos()).unwrap_or(i64::MAX)
    })
}

/// Nanoseconds since the host started capturing, on a clock that never
/// jumps. Windows has no `CLOCK_MONOTONIC`; `Instant` is the
/// `QueryPerformanceCounter` clock, which the capture timestamps are only
/// compared with.
#[cfg(not(target_os = "linux"))]
#[must_use]
pub fn monotonic_ns() -> i64 {
    static EPOCH: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    let epoch = *EPOCH.get_or_init(Instant::now);
    i64::try_from(epoch.elapsed().as_nanos()).unwrap_or(i64::MAX)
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

/// Decides which frames to pass on so that they are at least an interval apart
/// on average.
///
/// Frames that arrive on a steady cadence keep it: a 60 Hz source paced to
/// 30 Hz passes every other frame, and one paced to its own rate passes every
/// frame even with a millisecond of jitter either way. A frame that arrives
/// late starts a new cadence from itself, so a screen that changes now and
/// then has each change passed on as soon as it comes.
#[derive(Debug, Default)]
pub struct FramePacer {
    /// The earliest a frame may be passed on, give or take the slack.
    next: Option<Instant>,
}

impl FramePacer {
    /// Whether a frame arriving at `now` should be passed on, at most one per
    /// `interval`. Zero means no limit.
    pub fn admit(&mut self, now: Instant, interval: Duration) -> bool {
        if interval.is_zero() {
            self.next = None;
            return true;
        }
        // Frames from a compositor arrive with a little jitter. Without some
        // slack, a frame a fraction early would be dropped and the next one
        // passed a whole frame late.
        let slack = interval / 8;
        let next = match self.next {
            Some(next) if now + slack < next => return false,
            // A frame within the slack of its slot keeps the cadence; one
            // that is late moves it, less the slack, so that a frame a little
            // late does not leave every later one a little late too.
            Some(next) => (next + interval).max(now + interval.saturating_sub(slack)),
            None => now + interval,
        };
        self.next = Some(next);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    /// Feeds `arrivals` (offsets from a start time) to a new pacer and returns
    /// the offsets it passed.
    fn passed(arrivals: &[Duration], interval: Duration) -> Vec<Duration> {
        let t0 = Instant::now();
        let mut pacer = FramePacer::default();
        arrivals
            .iter()
            .copied()
            .filter(|&at| pacer.admit(t0 + at, interval))
            .collect()
    }

    #[test]
    fn test_zero_interval_passes_everything() {
        let arrivals: Vec<_> = (0..10).map(ms).collect();
        assert_eq!(passed(&arrivals, Duration::ZERO), arrivals);
    }

    #[test]
    fn test_60hz_paced_to_30hz_passes_every_other_frame() {
        let period = Duration::from_nanos(16_666_667);
        let arrivals: Vec<_> = (0..60).map(|i| period * i).collect();
        let out = passed(&arrivals, FrameInterval::for_fps(30));
        assert_eq!(out.len(), 30);
        for pair in out.windows(2) {
            assert_eq!(pair[1].checked_sub(pair[0]), Some(period * 2));
        }
    }

    #[test]
    fn test_jitter_at_the_target_rate_drops_nothing() {
        let period = Duration::from_nanos(16_666_667);
        // Alternately a millisecond early and a millisecond late.
        let arrivals: Vec<_> = (0..120_u32)
            .map(|i| {
                let on_time = period * i;
                if i % 2 == 0 {
                    on_time.saturating_sub(ms(1))
                } else {
                    on_time + ms(1)
                }
            })
            .collect();
        assert_eq!(passed(&arrivals, period).len(), 120);
    }

    #[test]
    fn test_a_burst_is_spread_to_one_frame_per_interval() {
        let arrivals: Vec<_> = (0..100).map(ms).collect();
        let out = passed(&arrivals, ms(20));
        assert_eq!(out, vec![ms(0), ms(18), ms(38), ms(58), ms(78), ms(98)]);
    }

    #[test]
    fn test_a_change_after_a_still_screen_passes_at_once() {
        let out = passed(&[ms(0), ms(5), ms(500), ms(505)], ms(16));
        assert_eq!(out, vec![ms(0), ms(500)]);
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
        // Off Linux the clock starts at zero with the first call.
        assert!(a >= 0);
        assert!(b - a >= 2_000_000, "{a} -> {b}");
    }
}
