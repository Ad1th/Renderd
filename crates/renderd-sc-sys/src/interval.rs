//! Exact frame intervals for `SCStreamConfiguration.minimumFrameInterval`.
//!
//! A `CMTime` is a rational number, `value / timescale` seconds. Built with a
//! microsecond timescale, 1/59.94 s (16 683.33 µs) and 1/144 s (6 944.44 µs)
//! both lose their fraction, so the capture cadence drifts against the
//! display and stutters every few seconds. These helpers keep the interval
//! exact: `1 / fps` for whole rates, `1001 / (fps × 1000)` for the NTSC
//! rates (59.94, 119.88, 239.76 Hz), and nanoseconds for anything else.
//!
//! The maths does not touch `CoreMedia`, so it is built and tested on every
//! platform; only the `ScreenStream` that uses it is macOS-only.

use std::time::Duration;

/// Nanoseconds per second, the fallback timescale.
pub const NANOS_PER_SEC: i32 = 1_000_000_000;

/// Highest frame rate snapped to an exact fraction.
const MAX_EXACT_RATE: u64 = 1_000;

/// A frame interval as a `CMTime` rational: `value / timescale` seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameInterval {
    /// Numerator, in units of `1 / timescale` seconds.
    pub value: i64,
    /// Units per second.
    pub timescale: i32,
}

impl FrameInterval {
    /// The exact interval for a whole frame rate: `1 / fps` seconds.
    ///
    /// Returns `None` for 0 fps or a rate that does not fit a `CMTime` timescale.
    #[must_use]
    pub fn from_fps(fps: u32) -> Option<Self> {
        if fps == 0 {
            return None;
        }
        Some(Self {
            value: 1,
            timescale: i32::try_from(fps).ok()?,
        })
    }

    /// The interval for a frame period, kept exact where it can be.
    ///
    /// A [`Duration`] holds whole nanoseconds, so 1/60 s arrives as
    /// 16 666 666 ns. A period within 1 ns of `1 / n` or `1001 / (n × 1000)`
    /// seconds (n up to 1000) is taken to mean that rate and returned as the
    /// exact fraction. Any other period keeps nanosecond precision.
    ///
    /// Returns `None` for a zero period.
    #[must_use]
    pub fn from_period(period: Duration) -> Option<Self> {
        let nanos = period.as_nanos();
        if nanos == 0 {
            return None;
        }
        Self::snap_whole_rate(nanos)
            .or_else(|| Self::snap_ntsc_rate(nanos))
            .or_else(|| Some(Self::in_nanoseconds(period)))
    }

    /// `period` on a nanosecond timescale, or in whole seconds past ~292 years.
    fn in_nanoseconds(period: Duration) -> Self {
        i64::try_from(period.as_nanos()).map_or_else(
            |_| Self {
                value: i64::try_from(period.as_secs()).unwrap_or(i64::MAX),
                timescale: 1,
            },
            |value| Self {
                value,
                timescale: NANOS_PER_SEC,
            },
        )
    }

    /// `1 / n` seconds, when `nanos` is that period rounded to the nanosecond.
    fn snap_whole_rate(nanos: u128) -> Option<Self> {
        const NS: u128 = 1_000_000_000;
        let rate = (NS + nanos / 2) / nanos;
        if rate == 0 || rate > u128::from(MAX_EXACT_RATE) {
            return None;
        }
        // |nanos - NS / rate| <= 1, without leaving integers.
        if (nanos * rate).abs_diff(NS) > rate {
            return None;
        }
        Some(Self {
            value: 1,
            timescale: i32::try_from(rate).ok()?,
        })
    }

    /// `1001 / (n × 1000)` seconds, when `nanos` is that period rounded to the nanosecond.
    fn snap_ntsc_rate(nanos: u128) -> Option<Self> {
        const NS_1001: u128 = 1_001_000_000_000;
        let scaled = nanos * 1_000;
        let rate = (NS_1001 + scaled / 2) / scaled;
        if rate == 0 || rate > u128::from(MAX_EXACT_RATE) {
            return None;
        }
        // |nanos - 1001 s / (rate × 1000)| <= 1 ns.
        if (scaled * rate).abs_diff(NS_1001) > rate * 1_000 {
            return None;
        }
        Some(Self {
            value: 1_001,
            timescale: i32::try_from(rate * 1_000).ok()?,
        })
    }

    /// The interval in seconds, for logs and tests.
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn as_secs_f64(self) -> f64 {
        self.value as f64 / f64::from(self.timescale)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `value / timescale` equals `num / den` exactly.
    fn is_exactly(interval: FrameInterval, num: i64, den: i64) -> bool {
        i128::from(interval.value) * i128::from(den)
            == i128::from(num) * i128::from(interval.timescale)
    }

    #[test]
    fn whole_rates_from_fps_are_exact() {
        for fps in [24, 30, 60, 75, 120, 144, 165, 240] {
            let interval = FrameInterval::from_fps(fps).unwrap();
            assert!(
                is_exactly(interval, 1, i64::from(fps)),
                "{fps} fps: {interval:?}"
            );
        }
        assert_eq!(FrameInterval::from_fps(0), None);
    }

    #[test]
    fn whole_rate_periods_snap_to_exact_fractions() {
        for fps in [24u32, 30, 60, 90, 120, 144, 165, 240, 360] {
            let period = Duration::from_secs_f64(1.0 / f64::from(fps));
            let interval = FrameInterval::from_period(period).unwrap();
            assert!(
                is_exactly(interval, 1, i64::from(fps)),
                "{fps} Hz: {interval:?}"
            );
        }
    }

    #[test]
    fn ntsc_rate_periods_snap_to_exact_fractions() {
        // 23.976, 29.97, 59.94, 119.88 and 239.76 Hz.
        for base in [24u32, 30, 60, 120, 240] {
            let hz = f64::from(base) * 1000.0 / 1001.0;
            let period = Duration::from_secs_f64(1.0 / hz);
            let interval = FrameInterval::from_period(period).unwrap();
            assert!(
                is_exactly(interval, 1001, i64::from(base) * 1000),
                "{hz:.3} Hz: {interval:?}"
            );
        }
    }

    #[test]
    fn microsecond_timescale_would_have_drifted() {
        // What the old code did for 59.94 Hz: round to whole microseconds.
        let exact_ns = 1_001_000_000_000f64 / 60_000.0;
        let old_ns = (exact_ns / 1_000.0).round() * 1_000.0;
        // A third of a microsecond lost per frame is over 1 ms a minute: a
        // whole frame of phase every quarter of an hour.
        assert!((exact_ns - old_ns) * 3_596.0 > 1_000_000.0);

        let interval = FrameInterval::from_period(Duration::from_nanos(16_683_333)).unwrap();
        assert!(interval.as_secs_f64().mul_add(1e9, -exact_ns).abs() < 1e-3);
    }

    #[test]
    fn other_periods_keep_nanosecond_precision() {
        // A paced interval nudged off the display's rate keeps every nanosecond.
        let period = Duration::from_nanos(16_700_123);
        let interval = FrameInterval::from_period(period).unwrap();
        assert_eq!(
            interval,
            FrameInterval {
                value: 16_700_123,
                timescale: NANOS_PER_SEC
            }
        );
    }

    #[test]
    fn zero_and_huge_periods() {
        assert_eq!(FrameInterval::from_period(Duration::ZERO), None);
        let huge = FrameInterval::from_period(Duration::MAX).unwrap();
        assert_eq!(huge.timescale, 1);
        assert!(huge.value > 0);
        // Very slow rates fall back to nanoseconds instead of snapping.
        let slow = FrameInterval::from_period(Duration::from_secs(3)).unwrap();
        assert!(is_exactly(slow, 3, 1));
    }
}
