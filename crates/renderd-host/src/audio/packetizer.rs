//! Cutting captured samples into audio datagrams.

use renderd_frame::{encode_audio_datagram, AudioPacketHeader};

use crate::network::control::{AUDIO_CHANNELS, AUDIO_SAMPLE_RATE};

/// Sample frames in one datagram: 5 ms at 48 kHz.
pub const PACKET_FRAMES: usize = 240;

/// Samples (both channels) in one datagram.
pub const PACKET_SAMPLES: usize = PACKET_FRAMES * AUDIO_CHANNELS as usize;

/// Collects samples of any chunk length and cuts them into datagrams of
/// [`PACKET_FRAMES`] frames each, 960 bytes of PCM.
///
/// Each datagram gets the next sequence number, wrapping, and the capture
/// time of its first sample.
#[derive(Debug)]
pub struct Packetizer {
    pending: Vec<i16>,
    seq: u32,
}

impl Default for Packetizer {
    fn default() -> Self {
        Self::new()
    }
}

impl Packetizer {
    /// A packetizer whose first datagram has sequence number 0.
    #[must_use]
    pub fn new() -> Self {
        Self::starting_at(0)
    }

    /// A packetizer whose first datagram has sequence number `seq`.
    #[must_use]
    pub fn starting_at(seq: u32) -> Self {
        Self {
            pending: Vec::with_capacity(PACKET_SAMPLES * 4),
            seq,
        }
    }

    /// Adds `samples` (interleaved stereo) and hands every whole datagram
    /// they complete to `emit`.
    ///
    /// `end_us` is when the sample after the last one in `samples` would be
    /// captured, in microseconds on a monotonic clock: for a chunk handed
    /// over as soon as it was captured, the time now. Capture times of the
    /// datagrams are counted back from it at the stream's sample rate.
    pub fn push(&mut self, samples: &[i16], end_us: u64, mut emit: impl FnMut(Vec<u8>)) {
        self.pending.extend_from_slice(samples);
        let channels = AUDIO_CHANNELS as usize;
        let total_frames = (self.pending.len() / channels) as u64;
        let mut offset = 0;
        let mut pcm = Vec::with_capacity(PACKET_SAMPLES * 2);
        while self.pending.len() - offset >= PACKET_SAMPLES {
            let first_frame = (offset / channels) as u64;
            let behind_us = (total_frames - first_frame) * 1_000_000 / u64::from(AUDIO_SAMPLE_RATE);
            let header = AudioPacketHeader {
                seq: self.seq,
                capture_us: end_us.saturating_sub(behind_us),
            };
            pcm.clear();
            for sample in &self.pending[offset..offset + PACKET_SAMPLES] {
                pcm.extend_from_slice(&sample.to_le_bytes());
            }
            // 960 bytes always fits in an audio datagram.
            if let Ok(datagram) = encode_audio_datagram(header, &pcm) {
                emit(datagram);
            }
            self.seq = self.seq.wrapping_add(1);
            offset += PACKET_SAMPLES;
        }
        self.pending.drain(..offset);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use renderd_frame::{decode_audio_datagram, AUDIO_HEADER_SIZE};

    fn collect(packetizer: &mut Packetizer, samples: &[i16], end_us: u64) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        packetizer.push(samples, end_us, |d| out.push(d));
        out
    }

    #[test]
    fn test_packets_are_5ms_of_stereo() {
        assert_eq!(PACKET_SAMPLES, 480);
        let mut packetizer = Packetizer::new();
        let samples: Vec<i16> = (0..480).collect();
        let out = collect(&mut packetizer, &samples, 5_000);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].len(), AUDIO_HEADER_SIZE + 960);
        let (header, pcm) = decode_audio_datagram(&out[0]).unwrap();
        assert_eq!(header.seq, 0);
        assert_eq!(header.capture_us, 0);
        let decoded: Vec<i16> = pcm
            .chunks_exact(2)
            .map(|b| i16::from_le_bytes([b[0], b[1]]))
            .collect();
        assert_eq!(decoded, samples);
    }

    #[test]
    fn test_odd_chunks_are_joined_in_order() {
        let mut packetizer = Packetizer::new();
        let samples: Vec<i16> = (0..1440).collect();
        let mut out = Vec::new();
        let mut now = 0;
        // 70 samples (35 frames) at a time, the clock moving with them.
        for chunk in samples.chunks(70) {
            now += (chunk.len() as u64 / 2) * 1_000_000 / 48_000;
            out.extend(collect(&mut packetizer, chunk, now));
        }
        assert_eq!(out.len(), 3);
        let mut joined = Vec::new();
        for (i, datagram) in (0_u32..).zip(&out) {
            let (header, pcm) = decode_audio_datagram(datagram).unwrap();
            assert_eq!(header.seq, i);
            joined.extend(
                pcm.chunks_exact(2)
                    .map(|b| i16::from_le_bytes([b[0], b[1]])),
            );
        }
        assert_eq!(joined, samples);
    }

    #[test]
    fn test_capture_time_is_the_first_sample() {
        let mut packetizer = Packetizer::new();
        // Two and a half packets arrive at once, ending at 1 s: the first
        // packet began 12.5 ms earlier, the second 7.5 ms earlier.
        let samples = vec![0_i16; PACKET_SAMPLES * 5 / 2];
        let out = collect(&mut packetizer, &samples, 1_000_000);
        let times: Vec<u64> = out
            .iter()
            .map(|d| decode_audio_datagram(d).unwrap().0.capture_us)
            .collect();
        assert_eq!(times, [987_500, 992_500]);
        // The half packet waits for the rest; it began 2.5 ms before 1 s.
        let out = collect(&mut packetizer, &samples[..PACKET_SAMPLES / 2], 1_002_500);
        assert_eq!(
            decode_audio_datagram(&out[0]).unwrap().0.capture_us,
            997_500
        );
    }

    #[test]
    fn test_short_chunks_wait_and_seq_wraps() {
        let mut packetizer = Packetizer::starting_at(u32::MAX);
        assert_eq!(
            collect(&mut packetizer, &[1; PACKET_SAMPLES - 2], 0).len(),
            0
        );
        let out = collect(&mut packetizer, &[1; PACKET_SAMPLES + 2], 0);
        let seqs: Vec<u32> = out
            .iter()
            .map(|d| decode_audio_datagram(d).unwrap().0.seq)
            .collect();
        assert_eq!(seqs, [u32::MAX, 0]);
    }
}
