//! Where captured Linux frames go.
//!
//! Both Linux sources, the screen and the test pattern, produce frames on a
//! thread of their own and hand each one to a [`FrameSink`], which does what
//! the `ScreenCaptureKit` callback does on macOS: tell the refiner, then
//! submit the frame to the encoder.

use std::sync::Arc;
use std::time::Instant;

use super::pacing::{FrameInterval, FramePacer};
use crate::encode::{EncodePipeline, Submitted};
use crate::frame::RawFrame;
use crate::refine::StaticRefiner;

/// Submitted frames between two progress lines in the log.
const LOG_EVERY: u64 = 300;

/// Takes captured frames to the refiner and, no faster than the viewer
/// asked for, to the encoder.
pub struct FrameSink {
    encode: Arc<EncodePipeline>,
    refiner: Arc<StaticRefiner>,
    interval: FrameInterval,
    pacer: FramePacer,
    captured: u64,
    paced_out: u64,
    skipped: u64,
    submitted: u64,
}

impl std::fmt::Debug for FrameSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FrameSink")
            .field("captured", &self.captured)
            .field("submitted", &self.submitted)
            .finish_non_exhaustive()
    }
}

impl FrameSink {
    /// A sink feeding `encode`, through `refiner`, at most one frame per
    /// `interval`.
    pub fn new(
        encode: Arc<EncodePipeline>,
        refiner: Arc<StaticRefiner>,
        interval: FrameInterval,
    ) -> Self {
        Self {
            encode,
            refiner,
            interval,
            pacer: FramePacer::default(),
            captured: 0,
            paced_out: 0,
            skipped: 0,
            submitted: 0,
        }
    }

    /// Takes one captured frame.
    pub fn deliver(&mut self, frame: &RawFrame) {
        self.captured += 1;
        // As on macOS, the refiner sees every capture, and before the encoder
        // does. That includes a frame the pacer holds back: it is still the
        // newest picture, and if the screen stops there, the refiner's first
        // pass is what gets it to the viewer.
        self.refiner.on_capture(frame, frame.pts_ns);
        if !self.pacer.admit(Instant::now(), self.interval.get()) {
            self.paced_out += 1;
            return;
        }
        match self.encode.submit_frame(frame) {
            Ok(Submitted::Encoded) => {
                self.submitted += 1;
                if self.submitted == 1 {
                    tracing::info!(
                        width = frame.width,
                        height = frame.height,
                        stride = frame.stride,
                        format = ?frame.format,
                        pts_ns = frame.pts_ns,
                        "CapturePipeline: first captured frame submitted to the encoder"
                    );
                } else if self.submitted % LOG_EVERY == 0 {
                    tracing::info!(
                        captured = self.captured,
                        submitted = self.submitted,
                        paced_out = self.paced_out,
                        skipped = self.skipped,
                        "CapturePipeline: capture checkpoint"
                    );
                }
            }
            Ok(Submitted::Skipped) => self.skipped += 1,
            Err(e) => {
                if self.captured % LOG_EVERY == 1 {
                    tracing::warn!("submit_frame failed: {e}");
                }
            }
        }
    }
}
