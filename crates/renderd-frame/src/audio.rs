//! Audio datagram codec, and telling audio datagrams apart from video ones.
//!
//! Audio and video share the QUIC connection's datagrams. An audio datagram
//! starts with a 16-byte header laid over the video [`FragmentHeader`]:
//!
//! | bytes    | audio                            | video (`FragmentHeader`) |
//! |----------|----------------------------------|--------------------------|
//! | `0..8`   | `u64` LE capture timestamp, us   | `frame_id`               |
//! | `8..10`  | `u16` LE kind, [`AUDIO_KIND`]    | `frag_id`                |
//! | `10..12` | `u16` LE `0`                     | `frag_total`             |
//! | `12..16` | `u32` LE sequence number         | flags and `pts_offset_us`|
//!
//! Then up to [`AUDIO_MAX_PAYLOAD`] bytes of samples in the session's
//! `AudioFormat`.
//!
//! A valid video fragment always has `frag_total >= 1`, so `frag_total = 0`
//! marks a datagram that is not video, and the kind field says what it is.
//! A viewer that does not know audio decodes the header, fails
//! [`crate::ValidateHeader::validate`] on `frag_total = 0`, and drops the
//! datagram without touching its frame window. The host sends audio only to
//! a viewer that asked for it, so this is a fallback, not the normal path.
//!
//! [`FragmentHeader`]: crate::FragmentHeader

use crate::error::FrameError;
use crate::header::HEADER_SIZE;

/// Length of the audio datagram header; the same as the video header.
pub const AUDIO_HEADER_SIZE: usize = HEADER_SIZE;

/// Kind value (bytes `8..10`) of an audio datagram.
pub const AUDIO_KIND: u16 = 1;

/// Largest sample payload in one audio datagram, in bytes.
///
/// With the 16-byte header this is 1116 bytes, under the ~1160-byte datagram
/// limit of a QUIC path at the 1200-byte minimum MTU. 5 ms of 48 kHz stereo
/// 16-bit PCM is 960 bytes.
pub const AUDIO_MAX_PAYLOAD: usize = 1100;

/// Largest whole audio datagram, header included.
pub const AUDIO_MAX_DATAGRAM: usize = AUDIO_HEADER_SIZE + AUDIO_MAX_PAYLOAD;

/// What one received datagram carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DatagramKind {
    /// A video fragment: `frag_total` is not zero.
    Video,
    /// An audio packet: `frag_total` is zero and the kind is [`AUDIO_KIND`].
    Audio,
    /// Too short, or `frag_total` zero with a kind this build does not know.
    Unknown,
}

/// Says what `datagram` carries, from its first 16 bytes only.
#[must_use]
pub const fn classify_datagram(datagram: &[u8]) -> DatagramKind {
    if datagram.len() < HEADER_SIZE {
        return DatagramKind::Unknown;
    }
    let frag_total = u16::from_le_bytes([datagram[10], datagram[11]]);
    if frag_total != 0 {
        return DatagramKind::Video;
    }
    if u16::from_le_bytes([datagram[8], datagram[9]]) == AUDIO_KIND {
        DatagramKind::Audio
    } else {
        DatagramKind::Unknown
    }
}

/// Header fields of one audio datagram.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioPacketHeader {
    /// Grows by one per audio datagram, wrapping; shows loss and reordering.
    pub seq: u32,
    /// When the first sample was captured, in microseconds on the host clock.
    pub capture_us: u64,
}

/// Builds one audio datagram: the header, then `pcm`.
///
/// # Errors
/// Returns [`FrameError::AudioPayloadTooLarge`] if `pcm` is longer than
/// [`AUDIO_MAX_PAYLOAD`].
pub fn encode_audio_datagram(header: AudioPacketHeader, pcm: &[u8]) -> Result<Vec<u8>, FrameError> {
    if pcm.len() > AUDIO_MAX_PAYLOAD {
        return Err(FrameError::AudioPayloadTooLarge {
            got: pcm.len(),
            max: AUDIO_MAX_PAYLOAD,
        });
    }
    let mut out = Vec::with_capacity(AUDIO_HEADER_SIZE + pcm.len());
    out.extend_from_slice(&header.capture_us.to_le_bytes());
    out.extend_from_slice(&AUDIO_KIND.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&header.seq.to_le_bytes());
    out.extend_from_slice(pcm);
    Ok(out)
}

/// Reads one audio datagram into its header and its samples.
///
/// # Errors
/// Returns [`FrameError::NotAudio`] if [`classify_datagram`] does not say
/// [`DatagramKind::Audio`], or [`FrameError::AudioPayloadTooLarge`] if the
/// samples are longer than [`AUDIO_MAX_PAYLOAD`].
pub fn decode_audio_datagram(datagram: &[u8]) -> Result<(AudioPacketHeader, &[u8]), FrameError> {
    if classify_datagram(datagram) != DatagramKind::Audio {
        return Err(FrameError::NotAudio);
    }
    let pcm = &datagram[AUDIO_HEADER_SIZE..];
    if pcm.len() > AUDIO_MAX_PAYLOAD {
        return Err(FrameError::AudioPayloadTooLarge {
            got: pcm.len(),
            max: AUDIO_MAX_PAYLOAD,
        });
    }
    let mut capture = [0u8; 8];
    capture.copy_from_slice(&datagram[0..8]);
    let mut seq = [0u8; 4];
    seq.copy_from_slice(&datagram[12..16]);
    Ok((
        AudioPacketHeader {
            seq: u32::from_le_bytes(seq),
            capture_us: u64::from_le_bytes(capture),
        },
        pcm,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flags::{FLAG_FIRST_FRAG, FLAG_LAST_FRAG};
    use crate::header::FragmentHeader;
    use crate::validate::ValidateHeader;

    const HEADER: AudioPacketHeader = AudioPacketHeader {
        seq: 0xDEAD_BEEF,
        capture_us: 0x0123_4567_89AB_CDEF,
    };

    #[test]
    fn test_audio_round_trip() {
        let pcm: Vec<u8> = (0..960_u32).map(|i| (i % 251) as u8).collect();
        let datagram = encode_audio_datagram(HEADER, &pcm).unwrap();
        assert_eq!(datagram.len(), AUDIO_HEADER_SIZE + 960);
        assert_eq!(classify_datagram(&datagram), DatagramKind::Audio);
        let (header, samples) = decode_audio_datagram(&datagram).unwrap();
        assert_eq!(header, HEADER);
        assert_eq!(samples, &pcm[..]);
    }

    #[test]
    fn test_empty_and_full_payloads() {
        let empty = encode_audio_datagram(HEADER, &[]).unwrap();
        assert_eq!(decode_audio_datagram(&empty).unwrap().1, &[] as &[u8]);

        let full = encode_audio_datagram(HEADER, &[7; AUDIO_MAX_PAYLOAD]).unwrap();
        assert_eq!(full.len(), AUDIO_MAX_DATAGRAM);
        assert_eq!(
            decode_audio_datagram(&full).unwrap().1.len(),
            AUDIO_MAX_PAYLOAD
        );
    }

    #[test]
    fn test_oversized_payload_is_refused_both_ways() {
        let err = encode_audio_datagram(HEADER, &[0; AUDIO_MAX_PAYLOAD + 1]).unwrap_err();
        assert_eq!(
            err,
            FrameError::AudioPayloadTooLarge {
                got: AUDIO_MAX_PAYLOAD + 1,
                max: AUDIO_MAX_PAYLOAD
            }
        );
        let mut datagram = encode_audio_datagram(HEADER, &[0; AUDIO_MAX_PAYLOAD]).unwrap();
        datagram.push(0);
        assert!(matches!(
            decode_audio_datagram(&datagram),
            Err(FrameError::AudioPayloadTooLarge { .. })
        ));
    }

    /// Every valid video fragment classifies as video and never decodes as
    /// audio.
    #[test]
    fn test_video_fragments_are_never_audio() {
        for (frag_id, frag_total) in [(0_u16, 1_u16), (1, 2), (0, 1024), (1, 1)] {
            let header = FragmentHeader {
                frame_id: u64::MAX,
                frag_id,
                frag_total,
                flags: FLAG_FIRST_FRAG | FLAG_LAST_FRAG,
                pts_offset_us: 0,
            };
            let mut buf = [0u8; HEADER_SIZE + 4];
            header.encode(&mut buf).unwrap();
            assert_eq!(classify_datagram(&buf), DatagramKind::Video);
            assert_eq!(decode_audio_datagram(&buf), Err(FrameError::NotAudio));
        }
    }

    /// A viewer that does not know audio reads the header as a video
    /// fragment and rejects it before it reaches the frame window.
    #[test]
    fn test_old_viewers_reject_audio_as_video() {
        let datagram = encode_audio_datagram(HEADER, &[0; 960]).unwrap();
        let as_video = FragmentHeader::decode(&datagram).unwrap();
        assert_eq!(as_video.frag_total, 0);
        assert!(as_video.validate().is_err());
    }

    #[test]
    fn test_short_and_unknown_kinds() {
        assert_eq!(classify_datagram(&[0; 15]), DatagramKind::Unknown);
        let mut datagram = encode_audio_datagram(HEADER, &[]).unwrap();
        datagram[8] = 2;
        assert_eq!(classify_datagram(&datagram), DatagramKind::Unknown);
        assert_eq!(decode_audio_datagram(&datagram), Err(FrameError::NotAudio));
    }
}
