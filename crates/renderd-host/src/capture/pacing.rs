//! Timing of captured frames: their timestamps, and holding them to the rate
//! the viewer can show.
//!
//! On macOS `ScreenCaptureKit` stamps each frame and paces itself to the
//! `minimumFrameInterval` it is given. On Linux neither the portal's `PipeWire`
//! stream nor the test pattern does that for us, so both sources stamp their
//! frames here and drop the ones that come too soon after the last.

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_monotonic_clock_moves_forward() {
        let a = monotonic_ns();
        std::thread::sleep(Duration::from_millis(2));
        let b = monotonic_ns();
        assert!(a > 0);
        assert!(b - a >= 2_000_000, "{a} -> {b}");
    }
}
