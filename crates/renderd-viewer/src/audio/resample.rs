//! Fits the host's audio to the output device: channel mix and sample rate.
//!
//! The host sends 48 kHz stereo (or mono). Most devices take that as is and
//! this is then a plain copy. When a device differs:
//!
//! - **Channels.** Mono to a mono device is a copy; stereo to mono is the
//!   average of left and right. To a device with two or more channels, left
//!   and right go to its first two channels (mono goes to both) and the
//!   others stay silent.
//! - **Sample rate.** Linear interpolation between neighbouring input
//!   frames. It is cheap and has no latency; it lets some aliasing through
//!   when it lowers the rate, which is fine for a fallback that only runs
//!   when the device cannot take 48 kHz.

/// Converts interleaved i16 input to interleaved f32 output at another
/// rate and channel count. Keeps its place across calls.
#[derive(Debug)]
pub struct Resampler {
    in_channels: usize,
    out_channels: usize,
    /// Input frames per output frame.
    step: f64,
    /// Position of the next output frame, in input frames from `pending[0]`.
    pos: f64,
    /// Input frames, already mixed to stereo, not yet passed.
    pending: Vec<[f32; 2]>,
}

impl Resampler {
    /// A resampler from `in_rate` Hz with `in_channels` (1 or 2) to
    /// `out_rate` Hz with `out_channels`.
    ///
    /// # Panics
    /// If a rate or a channel count is zero, or `in_channels` is above 2.
    #[must_use]
    pub fn new(in_rate: u32, in_channels: usize, out_rate: u32, out_channels: usize) -> Self {
        assert!(in_rate > 0 && out_rate > 0, "sample rates must not be zero");
        assert!(
            (1..=2).contains(&in_channels),
            "input must be mono or stereo"
        );
        assert!(out_channels > 0, "output needs at least one channel");
        Self {
            in_channels,
            out_channels,
            step: f64::from(in_rate) / f64::from(out_rate),
            pos: 0.0,
            pending: Vec::with_capacity(4096),
        }
    }

    /// Input frames to [`Self::push`] before [`Self::render`] can fill
    /// `out_frames` output frames.
    #[must_use]
    pub fn input_needed(&self, out_frames: usize) -> usize {
        if out_frames == 0 {
            return 0;
        }
        // The last output frame reads input frames `i` and `i + 1`.
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            clippy::cast_precision_loss
        )]
        let last = ((out_frames - 1) as f64)
            .mul_add(self.step, self.pos)
            .floor() as usize;
        (last + 2).saturating_sub(self.pending.len())
    }

    /// Adds interleaved input samples, a whole number of frames.
    pub fn push(&mut self, input: &[i16]) {
        let scale = |s: i16| f32::from(s) / 32768.0;
        for frame in input.chunks_exact(self.in_channels) {
            let left = scale(frame[0]);
            let right = frame.get(1).map_or(left, |&s| scale(s));
            self.pending.push([left, right]);
        }
    }

    /// Fills `out` (interleaved, a whole number of output frames) from the
    /// input pushed so far. Frames past the end of the input repeat the last
    /// one; push [`Self::input_needed`] frames first to avoid that.
    pub fn render(&mut self, out: &mut [f32]) {
        let last = self.pending.last().copied().unwrap_or([0.0; 2]);
        for frame in out.chunks_exact_mut(self.out_channels) {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let i = self.pos.floor() as usize;
            #[allow(clippy::cast_possible_truncation)]
            let t = (self.pos - self.pos.floor()) as f32;
            let a = self.pending.get(i).copied().unwrap_or(last);
            let b = self.pending.get(i + 1).copied().unwrap_or(a);
            let left = (b[0] - a[0]).mul_add(t, a[0]);
            let right = (b[1] - a[1]).mul_add(t, a[1]);
            self.mix_into(frame, left, right);
            self.pos += self.step;
        }
        // Forget the input frames every later output frame is past.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let done = (self.pos.floor() as usize).min(self.pending.len());
        self.pending.drain(..done);
        #[allow(clippy::cast_precision_loss)]
        let done = done as f64;
        self.pos -= done;
    }

    fn mix_into(&self, frame: &mut [f32], left: f32, right: f32) {
        if self.out_channels == 1 {
            frame[0] = if self.in_channels == 1 {
                left
            } else {
                (left + right) * 0.5
            };
        } else {
            frame[0] = left;
            frame[1] = right;
            frame[2..].fill(0.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(r: &mut Resampler, input: &[i16], out_frames: usize, out_ch: usize) -> Vec<f32> {
        r.push(input);
        let mut out = vec![9.0; out_frames * out_ch];
        r.render(&mut out);
        out
    }

    const HALF: i16 = 16384;

    #[test]
    fn test_same_rate_stereo_is_a_copy() {
        let mut r = Resampler::new(48_000, 2, 48_000, 2);
        assert_eq!(r.input_needed(3), 4);
        let out = run(&mut r, &[HALF, -HALF, 0, HALF, -HALF, 0, 0, 0], 3, 2);
        assert_eq!(out, vec![0.5, -0.5, 0.0, 0.5, -0.5, 0.0]);
    }

    #[test]
    fn test_stereo_to_mono_averages() {
        let mut r = Resampler::new(48_000, 2, 48_000, 1);
        let out = run(&mut r, &[HALF, 0, HALF, HALF, 0, 0], 2, 1);
        assert_eq!(out, vec![0.25, 0.5]);
    }

    #[test]
    fn test_extra_output_channels_are_silent_and_mono_fills_both() {
        let mut r = Resampler::new(48_000, 1, 48_000, 4);
        let out = run(&mut r, &[HALF, 0], 1, 4);
        assert_eq!(out, vec![0.5, 0.5, 0.0, 0.0]);
    }

    #[test]
    fn test_upsampling_interpolates() {
        // 24 kHz to 48 kHz: every other output frame is a midpoint.
        let mut r = Resampler::new(24_000, 1, 48_000, 1);
        assert_eq!(r.input_needed(4), 3);
        let out = run(&mut r, &[0, HALF, 0], 4, 1);
        assert_eq!(out, vec![0.0, 0.25, 0.5, 0.25]);
    }

    #[test]
    fn test_downsampling_skips_frames() {
        let mut r = Resampler::new(48_000, 1, 24_000, 1);
        let out = run(&mut r, &[0, 1000, 2000, 3000, 4000, 5000], 3, 1);
        let want: Vec<f32> = [0_i16, 2000, 4000]
            .iter()
            .map(|&s| f32::from(s) / 32768.0)
            .collect();
        assert_eq!(out, want);
    }

    #[test]
    fn test_place_is_kept_across_calls() {
        // A ramp resampled 44.1 kHz -> 48 kHz in small calls matches one call.
        let ramp: Vec<i16> = (0..2000).map(|i| i * 10).collect();
        let mut whole = Resampler::new(44_100, 1, 48_000, 1);
        let total = 2000 * 48_000 / 44_100 - 2;
        let one = run(&mut whole, &ramp, total, 1);

        let mut parts = Resampler::new(44_100, 1, 48_000, 1);
        let mut fed = 0;
        let mut got = Vec::new();
        while got.len() < total {
            let n = 37.min(total - got.len());
            let need = parts.input_needed(n);
            parts.push(&ramp[fed..fed + need]);
            fed += need;
            let mut out = vec![0.0; n];
            parts.render(&mut out);
            got.extend(out);
        }
        assert_eq!(got.len(), one.len());
        for (a, b) in got.iter().zip(&one) {
            assert!((a - b).abs() < 1e-6, "{a} != {b}");
        }
        // The ramp rises evenly, so the output does too.
        assert!(got.windows(2).all(|w| w[1] > w[0]));
    }

    #[test]
    fn test_input_needed_counts_what_is_pending() {
        let mut r = Resampler::new(48_000, 2, 48_000, 2);
        r.push(&[0; 10]);
        assert_eq!(r.input_needed(4), 0);
        assert_eq!(r.input_needed(6), 2);
    }
}
