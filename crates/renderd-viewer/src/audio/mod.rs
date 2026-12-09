//! The host's audio, played on this computer.
//!
//! Audio datagrams carry 5 ms of interleaved 16-bit PCM each, 48 kHz
//! stereo, about 1.5 Mbit/s. An [`AudioFeed`] checks each one and stores it
//! in a [`JitterBuffer`], which puts packets back in order and holds about
//! 40 ms so late packets still make it. [`AudioPlayback`] plays the feed on
//! the default output device; a [`Resampler`] fits the audio to the device
//! when it does not take the session's rate and channels.
//!
//! Audio plays only when the host turned it on in `SessionConfig`
//! ([`StreamFormat::for_session`]).

pub mod jitter;
pub mod playback;
pub mod resample;

use std::sync::{Arc, Mutex, PoisonError};

use renderd_proto::generated::renderd::{audio_format::Codec, SessionConfig};

pub use jitter::{JitterBuffer, JitterStats, PushOutcome};
pub use playback::AudioPlayback;
pub use resample::Resampler;

/// Audio the jitter buffer waits for before it plays.
pub const TARGET_MS: u32 = 40;

/// Audio the jitter buffer holds at most; above it the oldest is dropped.
pub const MAX_MS: u32 = 200;

/// The PCM format of a session's audio datagrams.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamFormat {
    /// Samples per second per channel.
    pub sample_rate: u32,
    /// Interleaved channels, 1 or 2.
    pub channels: u16,
}

impl StreamFormat {
    /// 48 kHz stereo, what the host sends.
    pub const DEFAULT: Self = Self {
        sample_rate: 48_000,
        channels: 2,
    };

    /// The audio format of a session, if it has audio on.
    ///
    /// `Ok(None)` when `audio_enabled` is off.
    ///
    /// # Errors
    /// When audio is on but the format is missing or not one this viewer
    /// plays: 16-bit PCM, mono or stereo, 8 to 192 kHz.
    pub fn for_session(config: &SessionConfig) -> Result<Option<Self>, String> {
        if !config.audio_enabled {
            return Ok(None);
        }
        let format = config
            .audio_format
            .as_ref()
            .ok_or_else(|| "the host did not say its audio format".to_string())?;
        if format.codec != Codec::PcmS16le as i32 {
            return Err(format!("unknown audio codec {}", format.codec));
        }
        let channels = u16::try_from(format.channels)
            .ok()
            .filter(|c| (1..=2).contains(c))
            .ok_or_else(|| format!("{} audio channels are not supported", format.channels))?;
        if !(8_000..=192_000).contains(&format.sample_rate) {
            return Err(format!(
                "an audio rate of {} Hz is not supported",
                format.sample_rate
            ));
        }
        Ok(Some(Self {
            sample_rate: format.sample_rate,
            channels,
        }))
    }

    /// Bytes in one frame (one sample per channel).
    #[must_use]
    pub const fn frame_bytes(self) -> usize {
        2 * self.channels as usize
    }
}

/// Why an audio datagram was dropped before the jitter buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioDrop {
    /// Not an audio datagram, or its header or length is wrong.
    Malformed(String),
    /// No samples, or not a whole number of frames.
    BadLength(usize),
}

/// The receive side of a session's audio: checks datagrams and stores them
/// for playback. Clones share one buffer.
#[derive(Debug, Clone)]
pub struct AudioFeed {
    format: StreamFormat,
    buffer: Arc<Mutex<JitterBuffer>>,
}

impl AudioFeed {
    /// An empty feed for audio in `format`.
    #[must_use]
    pub fn new(format: StreamFormat) -> Self {
        let buffer = JitterBuffer::with_millis(
            usize::from(format.channels),
            format.sample_rate,
            TARGET_MS,
            MAX_MS,
        );
        Self {
            format,
            buffer: Arc::new(Mutex::new(buffer)),
        }
    }

    /// The format this feed takes.
    #[must_use]
    pub const fn format(&self) -> StreamFormat {
        self.format
    }

    /// Checks one audio datagram and stores its samples.
    ///
    /// # Errors
    /// When the datagram is not a well-formed audio datagram, or its samples
    /// are empty, over `AUDIO_MAX_PAYLOAD`, or not whole frames.
    pub fn push_datagram(&self, datagram: &[u8]) -> Result<PushOutcome, AudioDrop> {
        let (header, pcm) = renderd_frame::decode_audio_datagram(datagram)
            .map_err(|e| AudioDrop::Malformed(format!("{e:?}")))?;
        if pcm.is_empty()
            || pcm.len() > renderd_frame::AUDIO_MAX_PAYLOAD
            || pcm.len() % self.format.frame_bytes() != 0
        {
            return Err(AudioDrop::BadLength(pcm.len()));
        }
        // Convert before taking the lock, so the audio callback never waits
        // on it.
        let samples: Vec<i16> = pcm
            .chunks_exact(2)
            .map(|b| i16::from_le_bytes([b[0], b[1]]))
            .collect();
        Ok(self.lock().push(header.seq, samples))
    }

    /// Fills `out` with the next interleaved samples, silence where there
    /// is no audio.
    pub fn pull(&self, out: &mut [i16]) {
        self.lock().pull(out);
    }

    /// The jitter buffer's counters.
    #[must_use]
    pub fn stats(&self) -> JitterStats {
        self.lock().stats()
    }

    /// Frames waiting to play.
    #[must_use]
    pub fn buffered_frames(&self) -> usize {
        self.lock().buffered_frames()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, JitterBuffer> {
        // The buffer stays consistent even if a holder panicked.
        self.buffer.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use renderd_frame::{encode_audio_datagram, AudioPacketHeader, AUDIO_MAX_PAYLOAD};
    use renderd_proto::generated::renderd::AudioFormat;

    fn datagram(seq: u32, pcm: &[u8]) -> Vec<u8> {
        encode_audio_datagram(AudioPacketHeader { seq, capture_us: 0 }, pcm).unwrap()
    }

    fn config(enabled: bool, format: Option<AudioFormat>) -> SessionConfig {
        SessionConfig {
            audio_enabled: enabled,
            audio_format: format,
            ..SessionConfig::default()
        }
    }

    fn pcm_format(sample_rate: u32, channels: u32) -> AudioFormat {
        AudioFormat {
            sample_rate,
            channels,
            codec: Codec::PcmS16le as i32,
        }
    }

    #[test]
    fn test_audio_off_means_no_format() {
        let off = config(false, Some(pcm_format(48_000, 2)));
        assert_eq!(StreamFormat::for_session(&off), Ok(None));
    }

    #[test]
    fn test_session_format_is_checked() {
        let on = config(true, Some(pcm_format(48_000, 2)));
        assert_eq!(
            StreamFormat::for_session(&on),
            Ok(Some(StreamFormat::DEFAULT))
        );
        assert!(StreamFormat::for_session(&config(true, None)).is_err());
        assert!(StreamFormat::for_session(&config(true, Some(pcm_format(48_000, 6)))).is_err());
        assert!(StreamFormat::for_session(&config(true, Some(pcm_format(0, 2)))).is_err());
        let mut unknown = pcm_format(48_000, 2);
        unknown.codec = 7;
        assert!(StreamFormat::for_session(&config(true, Some(unknown))).is_err());
    }

    #[test]
    fn test_feed_stores_good_datagrams() {
        let feed = AudioFeed::new(StreamFormat::DEFAULT);
        let pcm: Vec<u8> = (0..960_u32).map(|i| (i % 251) as u8).collect();
        assert_eq!(
            feed.push_datagram(&datagram(1, &pcm)),
            Ok(PushOutcome::Stored)
        );
        assert_eq!(feed.buffered_frames(), 240);
    }

    #[test]
    fn test_feed_refuses_bad_lengths() {
        let feed = AudioFeed::new(StreamFormat::DEFAULT);
        assert_eq!(
            feed.push_datagram(&datagram(1, &[0; 962])),
            Err(AudioDrop::BadLength(962))
        );
        assert_eq!(
            feed.push_datagram(&datagram(1, &[])),
            Err(AudioDrop::BadLength(0))
        );
        let mut too_long = datagram(1, &[0; AUDIO_MAX_PAYLOAD]);
        too_long.extend_from_slice(&[0; 4]);
        assert!(matches!(
            feed.push_datagram(&too_long),
            Err(AudioDrop::Malformed(_))
        ));
        assert!(matches!(
            feed.push_datagram(&[0; 8]),
            Err(AudioDrop::Malformed(_))
        ));
        assert_eq!(feed.buffered_frames(), 0);
    }

    #[test]
    fn test_feed_plays_samples_back_little_endian() {
        let feed = AudioFeed::new(StreamFormat::DEFAULT);
        // 40 ms of a frame (L = 1, R = -2) repeated, enough to start.
        let frame = [1_i16.to_le_bytes(), (-2_i16).to_le_bytes()].concat();
        for seq in 0..8 {
            feed.push_datagram(&datagram(seq, &frame.repeat(240)))
                .unwrap();
        }
        let mut out = [0_i16; 4];
        feed.pull(&mut out);
        assert_eq!(out, [1, -2, 1, -2]);
    }
}
