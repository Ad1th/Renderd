//! macOS `VideoToolbox` hardware video decoder integration (`renderd-viewer/src/decode/videotoolbox_decode.rs`).
//!
//! Hardware decodes incoming H.265 (HEVC) / H.264 video bitstream packets into BGRA8 image buffers using `VTDecompressionSession` (RFC-0002 §6.3).

#![allow(
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::cast_possible_truncation,
    clippy::option_if_let_else,
    clippy::too_many_lines
)]

use crate::decoder::{DecodedFrame, Decoder};
use crate::error::ViewerError;
use std::collections::VecDeque;
use std::fmt::Debug;
use std::sync::{Arc, Mutex};

/// Number of leading frames whose per-frame pipeline diagnostics are logged at INFO.
const DIAGNOSTIC_FRAMES: u64 = 8;

/// macOS `VideoToolbox` hardware video decoder.
pub struct VideoToolboxDecoder {
    initialized: bool,
    codec: String,
    width: u32,
    height: u32,
    output_queue: Arc<Mutex<VecDeque<DecodedFrame>>>,
    decoded_count: u64,
    #[cfg(target_os = "macos")]
    session: Option<renderd_vt_sys::DecompressionSession>,
    /// Parameter sets (VPS/SPS/PPS) the current session was built from. A
    /// keyframe carrying different ones — the host changed resolution — needs
    /// a new session.
    param_sets: Vec<u8>,
}

/// Splits an Annex-B byte stream into its NAL units, start codes removed.
#[cfg(any(target_os = "macos", test))]
fn annexb_nal_units(data: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            starts.push((i, i + 3));
            i += 3;
        } else {
            i += 1;
        }
    }
    starts
        .iter()
        .enumerate()
        .map(|(n, &(_, begin))| {
            let mut end = starts.get(n + 1).map_or(data.len(), |&(next, _)| next);
            // A four-byte start code leaves its leading zero on the previous unit.
            while end > begin && data[end - 1] == 0 {
                end -= 1;
            }
            &data[begin..end]
        })
        .filter(|nal| !nal.is_empty())
        .collect()
}

/// The parameter-set NAL units in `packet`, concatenated; empty when it has none.
#[cfg(any(target_os = "macos", test))]
fn parameter_sets(packet: &[u8], hevc: bool) -> Vec<u8> {
    let mut out = Vec::new();
    for nal in annexb_nal_units(packet) {
        let is_param_set = if hevc {
            (32..=34).contains(&((nal[0] >> 1) & 0x3F))
        } else {
            matches!(nal[0] & 0x1F, 7 | 8)
        };
        if is_param_set {
            out.extend_from_slice(nal);
        }
    }
    out
}

impl Debug for VideoToolboxDecoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VideoToolboxDecoder")
            .field("initialized", &self.initialized)
            .field("codec", &self.codec)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("decoded_count", &self.decoded_count)
            .finish_non_exhaustive()
    }
}

impl Default for VideoToolboxDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl VideoToolboxDecoder {
    /// Creates a new `VideoToolboxDecoder`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            initialized: false,
            codec: String::new(),
            width: 0,
            height: 0,
            output_queue: Arc::new(Mutex::new(VecDeque::new())),
            decoded_count: 0,
            #[cfg(target_os = "macos")]
            session: None,
            param_sets: Vec::new(),
        }
    }

    /// Returns the target video codec string (e.g. "hevc" or "h264").
    #[must_use]
    pub fn codec(&self) -> &str {
        &self.codec
    }

    /// Returns total count of decoded frames.
    #[must_use]
    pub const fn decoded_count(&self) -> u64 {
        self.decoded_count
    }
}

impl Decoder for VideoToolboxDecoder {
    fn initialize(&mut self, codec: &str, width: u32, height: u32) -> Result<(), ViewerError> {
        self.codec = codec.to_lowercase();
        self.width = width;
        self.height = height;

        self.initialized = true;

        tracing::info!(
            codec = %self.codec,
            width = width,
            height = height,
            "VideoToolboxDecoder initialized successfully"
        );

        Ok(())
    }

    fn decode_packet(
        &mut self,
        packet: &[u8],
        frame_id: u64,
        pts_ns: u64,
    ) -> Result<(), ViewerError> {
        if !self.initialized {
            tracing::error!("VT_TRACE: decode_packet called on uninitialized decoder!");
            return Err(ViewerError::Decoder("Decoder not initialized".to_string()));
        }

        // Per-frame diagnostics run at the source frame rate; formatting and emitting
        // them at INFO for every frame costs more than the decode itself. Keep the first
        // few frames at INFO for bring-up and drop the steady state to TRACE.
        let is_diagnostic = self.decoded_count < DIAGNOSTIC_FRAMES;
        if is_diagnostic {
            tracing::info!(
                frame_id = frame_id,
                pts_ns = pts_ns,
                packet_len = packet.len(),
                first_8_bytes = ?&packet[..8.min(packet.len())],
                "VT_TRACE [1]: VideoToolboxDecoder::decode_packet called"
            );
        } else {
            tracing::trace!(frame_id, pts_ns, packet_len = packet.len(), "decode_packet");
        }

        #[cfg(target_os = "macos")]
        {
            let hevc = !matches!(self.codec.as_str(), "h264" | "avc" | "avc1");
            let param_sets = parameter_sets(packet, hevc);
            if !param_sets.is_empty() && param_sets != self.param_sets {
                if let Some(ref session) = self.session {
                    tracing::info!("New stream parameters (resolution change); rebuilding decoder");
                    let _ = session.wait_for_async_frames();
                }
                self.session = None;
                self.param_sets = param_sets;
            }
            if self.session.is_none() {
                tracing::info!("VT_TRACE [2]: Attempting DecompressionSession::from_nal with incoming packet...");
                let vt_codec = match self.codec.as_str() {
                    "h264" | "avc" | "avc1" => renderd_vt_sys::VideoCodec::H264,
                    _ => renderd_vt_sys::VideoCodec::Hevc,
                };

                let queue = Arc::clone(&self.output_queue);
                let first_frame_logged = Arc::new(std::sync::atomic::AtomicBool::new(false));
                let count_atomic = Arc::new(std::sync::atomic::AtomicU64::new(0));
                let w = self.width;
                let h = self.height;

                let session_res = renderd_vt_sys::DecompressionSession::from_nal(
                    w as i32,
                    h as i32,
                    vt_codec,
                    packet,
                    move |err, flags, image_buffer, cb_frame_id, cb_pts_ns| {
                        tracing::trace!(
                            status_code = err.code(),
                            flags = flags,
                            image_buffer_null = image_buffer.is_null(),
                            cb_frame_id = cb_frame_id,
                            cb_pts_ns = cb_pts_ns,
                            "VT_TRACE [6]: Output callback invoked from VideoToolbox"
                        );

                        if err.code() != 0 || image_buffer.is_null() {
                            tracing::error!(
                                status_code = err.code(),
                                image_buffer_null = image_buffer.is_null(),
                                "VT_TRACE [6-ERR]: Decompression output callback error or null buffer"
                            );
                            return;
                        }

                        // Sized from the frame itself: a resolution change can
                        // make it bigger than the session it started as.
                        let (frame_w, frame_h) =
                            unsafe { renderd_vt_sys::get_pixel_buffer_dimensions(image_buffer) };
                        let mut buffer =
                            vec![0u8; (frame_w.max(w) as usize) * (frame_h.max(h) as usize) * 4];
                        let copy_res = unsafe {
                            renderd_vt_sys::copy_pixel_buffer_bgra(image_buffer, &mut buffer)
                        };

                        tracing::trace!(
                            copy_res = ?copy_res,
                            "VT_TRACE [7]: copy_pixel_buffer_bgra result"
                        );

                        if let Ok((actual_w, actual_h)) = copy_res {
                            let count =
                                count_atomic.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                            let out_frame_id = if cb_frame_id > 0 { cb_frame_id } else { count };
                            if count == 1
                                && !first_frame_logged
                                    .swap(true, std::sync::atomic::Ordering::Relaxed)
                            {
                                let first_64 = &buffer[..64.min(buffer.len())];
                                let min_val = buffer.iter().copied().min().unwrap_or(0);
                                let max_val = buffer.iter().copied().max().unwrap_or(0);
                                let mut unique_set = std::collections::HashSet::new();
                                for &byte in &buffer {
                                    unique_set.insert(byte);
                                }
                                tracing::info!(
                                    count = count,
                                    frame_id = out_frame_id,
                                    width = actual_w,
                                    height = actual_h,
                                    format = ?crate::decoder::PixelFormat::Bgra8,
                                    min_byte = min_val,
                                    max_byte = max_val,
                                    unique_bytes = unique_set.len(),
                                    first_64_bytes = ?first_64,
                                    "Decoder: decoded first frame bitstream into BGRA8 image buffer"
                                );
                            }

                            let frame = DecodedFrame {
                                frame_id: out_frame_id,
                                pts_ns: if cb_pts_ns >= 0 { cb_pts_ns as u64 } else { 0 },
                                width: actual_w,
                                height: actual_h,
                                format: crate::decoder::PixelFormat::Bgra8,
                                buffer,
                                decode_duration: std::time::Duration::from_millis(1),
                                gpu: None,
                            };

                            if let Ok(mut q) = queue.lock() {
                                while q.len() >= 4 {
                                    q.pop_front();
                                }
                                q.push_back(frame);
                                tracing::trace!(
                                    queue_len = q.len(),
                                    "VT_TRACE [8-SUCCESS]: Pushed DecodedFrame to output_queue"
                                );
                            } else {
                                tracing::error!("VT_TRACE [8-ERR]: output_queue mutex poisoned");
                            }
                        }
                    },
                );

                match session_res {
                    Ok(session) => {
                        tracing::info!("VT_TRACE [3]: DecompressionSession::from_nal succeeded");
                        self.session = Some(session);
                    }
                    Err(e) => {
                        tracing::error!(
                            "VT_TRACE [3-ERR]: DecompressionSession::from_nal failed: {e}"
                        );
                    }
                }
            }

            let Some(ref session) = self.session else {
                // Without a session nothing decodes. Report it rather than returning Ok,
                // so the caller sees a dead pipeline instead of a silently black screen.
                tracing::error!("VT_TRACE [4-ERR]: No active DecompressionSession to decode frame");
                return Err(ViewerError::Decoder(
                    "no active VTDecompressionSession; session creation failed".to_string(),
                ));
            };

            let frame_ctx = frame_id as usize as *mut std::ffi::c_void;
            if is_diagnostic {
                tracing::info!(
                    frame_id = frame_id,
                    pts_ns = pts_ns,
                    packet_len = packet.len(),
                    "VT_TRACE [4]: Calling session.decode_frame_with_ctx..."
                );
            }
            let decode_res = session.decode_frame_with_ctx(packet, pts_ns as i64, frame_ctx);
            if is_diagnostic {
                tracing::info!(
                    decode_res = ?decode_res,
                    frame_id = frame_id,
                    "VT_TRACE [5]: session.decode_frame_with_ctx returned"
                );
            }
            decode_res.map_err(|e| {
                ViewerError::Decoder(format!("VTDecompressionSessionDecodeFrame failed: {e:?}"))
            })?;
        }

        #[cfg(not(target_os = "macos"))]
        {
            let _ = (packet, frame_id, pts_ns);
        }

        self.decoded_count += 1;
        Ok(())
    }

    fn receive_frame(&mut self) -> Result<Option<DecodedFrame>, ViewerError> {
        if !self.initialized {
            return Err(ViewerError::Decoder("Decoder not initialized".to_string()));
        }
        if let Ok(mut q) = self.output_queue.lock() {
            let frame = q.pop_front();
            if frame.is_some() {
                tracing::trace!(
                    "VT_TRACE [9]: receive_frame popped a decoded frame from output_queue"
                );
            }
            Ok(frame)
        } else {
            Err(ViewerError::Decoder(
                "Output queue mutex poisoned".to_string(),
            ))
        }
    }

    fn reset(&mut self) -> Result<(), ViewerError> {
        #[cfg(target_os = "macos")]
        {
            // Drain in-flight callbacks before dropping the session, then drop it. The
            // session is built from the parameter sets of the stream that created it, so
            // a reconnect must rebuild it from the new stream's keyframe rather than
            // decode new frames against stale VPS/SPS/PPS.
            if let Some(ref session) = self.session {
                let _ = session.wait_for_async_frames();
            }
            self.session = None;
        }
        self.param_sets.clear();
        if let Ok(mut q) = self.output_queue.lock() {
            q.clear();
        }
        self.decoded_count = 0;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parameter_sets_are_found_in_annexb_keyframes() {
        // HEVC VPS (32), SPS (33), PPS (34), then an IDR slice (19).
        let packet = [
            0, 0, 0, 1, 0x40, 1, 0xAA, 0, 0, 0, 1, 0x42, 1, 0xBB, 0, 0, 1, 0x44, 1, 0xCC, 0, 0, 0,
            1, 0x26, 1, 0xDD,
        ];
        assert_eq!(
            parameter_sets(&packet, true),
            vec![0x40, 1, 0xAA, 0x42, 1, 0xBB, 0x44, 1, 0xCC]
        );
        // A P-frame slice alone carries none.
        assert_eq!(parameter_sets(&[0, 0, 0, 1, 0x02, 1, 0xEE], true).len(), 0);
        // H.264 SPS (7) and PPS (8).
        let h264 = [
            0, 0, 0, 1, 0x67, 0x11, 0, 0, 0, 1, 0x68, 0x22, 0, 0, 0, 1, 0x65, 0x33,
        ];
        assert_eq!(parameter_sets(&h264, false), vec![0x67, 0x11, 0x68, 0x22]);
    }

    #[test]
    fn test_videotoolbox_decoder_lifecycle() {
        let mut decoder = VideoToolboxDecoder::new();
        assert!(decoder.receive_frame().is_err() || decoder.codec().is_empty());

        decoder.initialize("hevc", 1920, 1080).unwrap();
        assert_eq!(decoder.codec(), "hevc");
        assert!(decoder.receive_frame().unwrap().is_none());
        assert!(decoder.reset().is_ok());
    }

    /// A packet that carries no usable parameter sets leaves the decoder without a
    /// session. That must surface as an error rather than a silent no-op, otherwise the
    /// viewer shows a black screen with nothing in the logs to explain it.
    #[cfg(target_os = "macos")]
    #[test]
    fn test_decode_without_session_reports_error() {
        let mut decoder = VideoToolboxDecoder::new();
        decoder.initialize("hevc", 1920, 1080).unwrap();

        // Six bytes of NAL header with no VPS/SPS/PPS: session creation cannot succeed.
        let truncated = vec![0x00, 0x00, 0x00, 0x01, 0x40, 0x01];
        let err = decoder
            .decode_packet(&truncated, 1, 16_666_666)
            .unwrap_err();
        assert!(
            matches!(err, ViewerError::Decoder(ref m) if m.contains("no active VTDecompressionSession")),
            "unexpected error: {err:?}"
        );
    }

    /// Decoding before `initialize` is a caller error.
    #[test]
    fn test_decode_before_initialize_is_error() {
        let mut decoder = VideoToolboxDecoder::new();
        assert!(decoder.decode_packet(&[0u8; 8], 1, 0).is_err());
    }
}
