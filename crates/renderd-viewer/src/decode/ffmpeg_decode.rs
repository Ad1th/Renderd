//! FFmpeg video decoding for Linux (`renderd-viewer/src/decode/ffmpeg_decode.rs`).
//!
//! Decodes on the GPU through VA-API when `viewer.hw_accel` is on and a VA-API
//! device handles the stream, and in software otherwise. Either way the
//! picture is copied back to system memory as packed NV12, which is what both
//! Linux presenters read.

// "FFmpeg" is a product name, not code, so clippy's backtick rule is wrong
// for it here.
#![allow(clippy::doc_markdown)]

use std::collections::VecDeque;
use std::time::Instant;

use renderd_ffmpeg::Codec;

use crate::decoder::{DecodedFrame, Decoder, PixelFormat};
use crate::error::ViewerError;

/// Packets still waiting for their picture. With low-delay decoding a
/// picture comes out of the packet that carries it, so this only has to
/// cover a decoder that holds one back.
const MAX_PENDING: usize = 16;

/// Decoded frames kept for [`Decoder::receive_frame`]. The receive loop
/// drains after every packet, so this only bounds memory when it does not:
/// the oldest frame is dropped, as it is the one least worth showing.
const MAX_OUTPUT: usize = 4;

/// A packet handed to FFmpeg whose picture has not come out yet.
#[derive(Debug, Clone, Copy)]
struct Pending {
    frame_id: u64,
    pts_ns: u64,
    submitted: Instant,
}

/// [`Decoder`] backed by FFmpeg's H.264 and HEVC decoders.
#[derive(Debug)]
pub struct FfmpegDecoder {
    /// Whether to try VA-API before software.
    hardware: bool,
    decoder: Option<renderd_ffmpeg::Decoder>,
    /// Whether a packet with parameter sets has arrived since the decoder
    /// was opened, reset or last failed. Until then nothing can decode.
    keyframe_seen: bool,
    pending: VecDeque<Pending>,
    output: VecDeque<DecodedFrame>,
}

impl FfmpegDecoder {
    /// Creates a decoder that tries VA-API first when `hardware` is set.
    #[must_use]
    pub fn new(hardware: bool) -> Self {
        renderd_ffmpeg::route_logs_to_tracing();
        Self {
            hardware,
            decoder: None,
            keyframe_seen: false,
            pending: VecDeque::new(),
            output: VecDeque::new(),
        }
    }

    /// Whether this machine decodes HEVC on the GPU, so it is worth offering
    /// first. The answer is probed once and cached.
    #[must_use]
    pub fn hevc_decodes_in_hardware() -> bool {
        renderd_ffmpeg::hevc_decodes_in_hardware()
    }

    /// Takes the submission record of the packet FFmpeg returned as `pts`,
    /// dropping older ones whose pictures never came.
    fn take_pending(&mut self, pts: i64) -> Option<Pending> {
        let frame_id = u64::try_from(pts).ok()?;
        let index = self.pending.iter().position(|p| p.frame_id == frame_id)?;
        self.pending.drain(..index);
        self.pending.pop_front()
    }
}

impl Decoder for FfmpegDecoder {
    fn initialize(&mut self, codec: &str, width: u32, height: u32) -> Result<(), ViewerError> {
        let codec = Codec::from_name(codec)
            .ok_or_else(|| ViewerError::Decoder(format!("Unsupported codec: {codec}")))?;
        let decoder = if self.hardware {
            renderd_ffmpeg::Decoder::with_hardware(codec)
        } else {
            renderd_ffmpeg::Decoder::new(codec)
        }
        .map_err(|e| ViewerError::Decoder(format!("Opening the {codec} decoder: {e}")))?;
        tracing::info!(
            %codec,
            width,
            height,
            hw_accel = self.hardware,
            "FFmpeg decoder initialized"
        );
        self.decoder = Some(decoder);
        self.keyframe_seen = false;
        self.pending.clear();
        self.output.clear();
        Ok(())
    }

    fn decode_packet(
        &mut self,
        packet: &[u8],
        frame_id: u64,
        pts_ns: u64,
    ) -> Result<(), ViewerError> {
        let decoder = self
            .decoder
            .as_mut()
            .ok_or_else(|| ViewerError::Decoder("Decoder not initialized".to_string()))?;
        // FFmpeg carries an opaque timestamp from packet to picture; the
        // frame id is used so the picture can be matched to its packet.
        let pts = i64::try_from(frame_id)
            .map_err(|_| ViewerError::Decoder(format!("Frame id {frame_id} out of range")))?;
        // FFmpeg drops or conceals a frame it has no references for without
        // always saying so. Refusing it here makes the receive loop ask the
        // host for a keyframe instead of waiting for one.
        if !self.keyframe_seen {
            if !renderd_ffmpeg::annexb::has_parameter_sets(packet, decoder.codec()) {
                return Err(ViewerError::Decoder(format!(
                    "Frame {frame_id}: waiting for a keyframe with parameter sets"
                )));
            }
            self.keyframe_seen = true;
        }
        // Stamped before the decode call: with no frame delay the picture
        // comes out of this same call, and stamping it afterwards reported
        // every decode as taking no time at all.
        let submitted = Instant::now();
        let pictures = decoder.decode(packet, pts).map_err(|e| {
            self.keyframe_seen = false;
            ViewerError::Decoder(format!("Frame {frame_id}: {e}"))
        })?;

        if self.pending.len() == MAX_PENDING {
            self.pending.pop_front();
        }
        self.pending.push_back(Pending {
            frame_id,
            pts_ns,
            submitted,
        });
        for picture in pictures {
            let Some(pending) = self.take_pending(picture.pts) else {
                tracing::debug!(pts = picture.pts, "Decoded picture with no matching packet");
                continue;
            };
            if self.output.len() == MAX_OUTPUT {
                self.output.pop_front();
            }
            self.output.push_back(DecodedFrame {
                frame_id: pending.frame_id,
                pts_ns: pending.pts_ns,
                width: picture.width,
                height: picture.height,
                format: PixelFormat::Nv12,
                buffer: picture.data,
                decode_duration: pending.submitted.elapsed(),
                gpu: None,
            });
        }
        Ok(())
    }

    fn receive_frame(&mut self) -> Result<Option<DecodedFrame>, ViewerError> {
        if self.decoder.is_none() {
            return Err(ViewerError::Decoder("Decoder not initialized".to_string()));
        }
        Ok(self.output.pop_front())
    }

    fn reset(&mut self) -> Result<(), ViewerError> {
        if let Some(decoder) = self.decoder.as_mut() {
            decoder.flush();
        }
        self.keyframe_seen = false;
        self.pending.clear();
        self.output.clear();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const H264: &[u8] =
        include_bytes!("../../../renderd-ffmpeg/tests/fixtures/pattern_200x120.h264");

    /// Splits an Annex-B H.264 stream into access units at each delimiter.
    fn access_units(stream: &[u8]) -> Vec<Vec<u8>> {
        let mut units: Vec<Vec<u8>> = Vec::new();
        for nal in renderd_ffmpeg::annexb::nal_units(stream) {
            if nal[0] & 0x1F == 9 {
                units.push(Vec::new());
            }
            if let Some(unit) = units.last_mut() {
                unit.extend_from_slice(&[0, 0, 0, 1]);
                unit.extend_from_slice(nal);
            }
        }
        units
    }

    fn drain(decoder: &mut FfmpegDecoder) -> Vec<DecodedFrame> {
        std::iter::from_fn(|| decoder.receive_frame().unwrap()).collect()
    }

    #[test]
    fn decodes_h264_to_packed_nv12() {
        let mut decoder = FfmpegDecoder::new(false);
        decoder.initialize("h264", 200, 120).unwrap();
        let mut frames = Vec::new();
        for (id, unit) in (1_u64..).zip(access_units(H264)) {
            decoder.decode_packet(&unit, id, id * 1000).unwrap();
            frames.extend(drain(&mut decoder));
        }
        assert_eq!(frames.len(), 6);
        for (id, frame) in (1_u64..).zip(&frames) {
            assert_eq!(frame.frame_id, id);
            assert_eq!(frame.pts_ns, id * 1000);
            assert_eq!((frame.width, frame.height), (200, 120));
            assert_eq!(frame.format, PixelFormat::Nv12);
            assert_eq!(frame.buffer.len(), 200 * 120 * 3 / 2);
            assert!(frame.gpu.is_none());
        }
    }

    #[test]
    fn hardware_requested_still_decodes() {
        let mut decoder = FfmpegDecoder::new(true);
        decoder.initialize("avc", 200, 120).unwrap();
        decoder.decode_packet(&access_units(H264)[0], 1, 0).unwrap();
        assert_eq!(drain(&mut decoder).len(), 1);
    }

    #[test]
    fn unknown_codec_is_refused() {
        let mut decoder = FfmpegDecoder::new(false);
        assert!(decoder.initialize("vp9", 200, 120).is_err());
    }

    #[test]
    fn decode_before_initialize_is_error() {
        let mut decoder = FfmpegDecoder::new(false);
        assert!(decoder.decode_packet(&access_units(H264)[0], 1, 0).is_err());
        assert!(decoder.receive_frame().is_err());
    }

    #[test]
    fn frames_before_a_keyframe_are_refused() {
        let units = access_units(H264);
        let mut decoder = FfmpegDecoder::new(false);
        decoder.initialize("h264", 200, 120).unwrap();
        let err = decoder.decode_packet(&units[1], 2, 0).unwrap_err();
        assert!(err.to_string().contains("keyframe"), "{err}");
        decoder.decode_packet(&units[0], 1, 0).unwrap();
        decoder.decode_packet(&units[1], 2, 0).unwrap();
        assert_eq!(drain(&mut decoder).len(), 2);

        decoder.reset().unwrap();
        assert!(decoder.decode_packet(&units[2], 3, 0).is_err());
    }

    #[test]
    fn undrained_output_keeps_the_newest_frames() {
        let mut decoder = FfmpegDecoder::new(false);
        decoder.initialize("h264", 200, 120).unwrap();
        for (id, unit) in (1_u64..).zip(access_units(H264)) {
            decoder.decode_packet(&unit, id, 0).unwrap();
        }
        let ids: Vec<u64> = drain(&mut decoder).iter().map(|f| f.frame_id).collect();
        assert_eq!(ids, [3, 4, 5, 6]);
    }

    #[test]
    fn reset_drops_queued_frames() {
        let mut decoder = FfmpegDecoder::new(false);
        decoder.initialize("h264", 200, 120).unwrap();
        decoder.decode_packet(&access_units(H264)[0], 1, 0).unwrap();
        decoder.reset().unwrap();
        assert!(decoder.receive_frame().unwrap().is_none());
    }
}
