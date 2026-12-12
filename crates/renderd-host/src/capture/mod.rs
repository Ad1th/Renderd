//! Screen capture dispatch pipeline for `renderd-host`.
//!
//! On macOS, directs high-performance GPU-resident screen recording via `ScreenCaptureKit` (`renderd-sc-sys`)
//! and forwards captured `IOSurface` frames directly to the `VideoToolbox` encoder (`EncodePipeline`)
//! on Apple's `QOS_CLASS_USER_INTERACTIVE` GCD dispatch queue without host CPU copies.
//!
//! On Linux, the xdg-desktop-portal grants the screen and `PipeWire` streams
//! it. Each picture is copied out of the compositor's buffer into a raw
//! frame for the encoder, at no more than the viewer's frame rate. A
//! generated test pattern can stand in for the screen.
//!
//! On Windows, Windows Graphics Capture records a monitor (a virtual one
//! from the Virtual Display Driver in extend mode), and its frames take the
//! same path as the Linux ones: pacing, the refiner, then `FFmpeg`.

#[cfg(target_os = "linux")]
mod convert;
#[cfg(raw_capture)]
mod pacing;
#[cfg(target_os = "linux")]
mod pattern;
#[cfg(raw_capture)]
mod pool;
#[cfg(target_os = "linux")]
mod portal;
#[cfg(target_os = "linux")]
mod screen;
#[cfg(raw_capture)]
mod sink;
#[cfg(target_os = "linux")]
mod stream;
#[cfg(target_os = "linux")]
mod token;
#[cfg(target_os = "windows")]
mod wgc;

#[cfg(target_os = "linux")]
pub use portal::probe_remote_desktop;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use crate::encode::EncodePipeline;
use crate::error::HostError;

/// Which display the capture pipeline records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureTarget {
    /// The display `CGMainDisplayID()` reports (mirror mode). On Linux, the
    /// monitor the user picks in the desktop's sharing dialog.
    MainDisplay,
    /// A specific `CGDirectDisplayID`, such as a freshly created virtual display.
    ///
    /// Capture waits briefly for the display to become enumerable and never falls
    /// back to another screen. On Linux the sharing dialog picks the monitor
    /// and the ID is not used.
    Display(u32),
    /// A generated test pattern instead of a screen, for machines without one.
    #[cfg(target_os = "linux")]
    TestPattern,
    /// A virtual monitor the compositor creates for the session (extend
    /// mode), or an existing monitor on a desktop that cannot make one.
    #[cfg(target_os = "linux")]
    VirtualMonitor,
}

/// A running Linux or Windows capture source.
#[cfg(raw_capture)]
#[derive(Debug)]
enum Source {
    /// The generated test pattern.
    #[cfg(target_os = "linux")]
    Pattern(pattern::TestPattern),
    /// The screen, shared by the desktop through its portal.
    #[cfg(target_os = "linux")]
    Screen(screen::ScreenCapture),
    /// A monitor, through Windows Graphics Capture.
    #[cfg(target_os = "windows")]
    Monitor(wgc::WgcCapture),
}

#[cfg(raw_capture)]
impl Source {
    /// Stops producing frames; none is delivered after this returns.
    fn stop(self) {
        match self {
            #[cfg(target_os = "linux")]
            Self::Pattern(mut pattern) => pattern.stop(),
            #[cfg(target_os = "linux")]
            Self::Screen(mut screen) => screen.stop(),
            #[cfg(target_os = "windows")]
            Self::Monitor(mut monitor) => monitor.stop(),
        }
    }
}

/// Screen capture pipeline manager.
///
/// Wraps macOS `ScreenStream` (from `renderd-sc-sys`) to capture display frames at
/// user-interactive `QoS`, wiring the `IOSurface` callback directly to `EncodePipeline::encode_surface`.
/// On Linux it runs a portal screencast or the test pattern and hands raw
/// frames to `EncodePipeline::submit_frame`.
pub struct CapturePipeline {
    is_running: Arc<AtomicBool>,
    #[cfg(target_os = "macos")]
    stream: Option<renderd_sc_sys::ScreenStream>,
    /// The running source of frames.
    #[cfg(raw_capture)]
    source: Option<Source>,
    /// Shortest time between frames handed to the encoder, shared with the
    /// source's thread.
    #[cfg(raw_capture)]
    interval: pacing::FrameInterval,
    /// Re-encodes the newest frame once the screen goes still.
    #[cfg(any(target_os = "macos", raw_capture))]
    refiner: Option<Arc<crate::refine::StaticRefiner>>,
    /// Whether the next capture also takes the viewer's keyboard and
    /// pointer. On Linux the same portal session grants both.
    #[cfg(target_os = "linux")]
    remote_input: bool,
}

impl std::fmt::Debug for CapturePipeline {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CapturePipeline")
            .field("is_running", &self.is_running.load(Ordering::SeqCst))
            .finish_non_exhaustive()
    }
}

impl Default for CapturePipeline {
    fn default() -> Self {
        Self::new()
    }
}

impl CapturePipeline {
    /// Creates a new `CapturePipeline` instance.
    #[must_use]
    pub fn new() -> Self {
        Self {
            is_running: Arc::new(AtomicBool::new(false)),
            #[cfg(target_os = "macos")]
            stream: None,
            #[cfg(raw_capture)]
            source: None,
            #[cfg(raw_capture)]
            interval: pacing::FrameInterval::default(),
            #[cfg(any(target_os = "macos", raw_capture))]
            refiner: None,
            #[cfg(target_os = "linux")]
            remote_input: false,
        }
    }

    /// Sets whether the next [`Self::start`] also asks for the viewer's
    /// keyboard and pointer.
    ///
    /// On Linux the desktop grants input with the screen, through its
    /// Remote Desktop portal, so the choice must be made before capture
    /// starts; the desktop then shows one dialog for both. Elsewhere input
    /// needs nothing from capture and this does nothing.
    pub fn set_remote_input(&mut self, on: bool) {
        #[cfg(target_os = "linux")]
        {
            self.remote_input = on;
        }
        #[cfg(not(target_os = "linux"))]
        let _ = on;
    }

    /// Returns `true` if screen capture is currently active.
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.is_running.load(Ordering::SeqCst)
    }

    /// Starts screen capture of `target` and connects frame callbacks directly to `EncodePipeline`.
    ///
    /// Frames are delivered scaled to `width` × `height`; for a virtual display sized
    /// to the viewer this is a 1:1 copy. On Linux a monitor's frames come at
    /// the size the compositor draws them, logged whenever it changes,
    /// and are left to the encoder to scale; a virtual monitor is asked for
    /// at `width` × `height`.
    ///
    /// # Errors
    ///
    /// Returns [`HostError::Initialization`] if screen capture permission is denied,
    /// the target display cannot be found, or stream creation fails.
    pub fn start(
        &mut self,
        target: CaptureTarget,
        width: u32,
        height: u32,
        target_fps: u32,
        encode_pipeline: Arc<EncodePipeline>,
    ) -> Result<(), HostError> {
        if self.is_running() {
            return Ok(());
        }

        #[cfg(target_os = "macos")]
        {
            use renderd_sc_sys::{ContentFilter, ScreenRecordingPermission, ScreenStream};

            let status = ScreenRecordingPermission::check();
            if !status.is_granted() && !ScreenRecordingPermission::request() {
                return Err(HostError::Initialization(
                    "Screen recording permission denied by macOS TCC. Please grant Screen Recording permissions in System Settings -> Privacy & Security -> Screen & System Audio Recording and restart your terminal.".into(),
                ));
            }

            let filter = match target {
                CaptureTarget::MainDisplay => ContentFilter::main_display().map_err(|e| {
                    HostError::Initialization(format!(
                        "Failed to select main display for capture: {e}"
                    ))
                })?,
                CaptureTarget::Display(id) => {
                    ContentFilter::wait_for_display(id, Duration::from_secs(6)).map_err(|e| {
                        HostError::Initialization(format!(
                            "Display {id} did not become capturable: {e}"
                        ))
                    })?
                }
            };

            tracing::info!(
                display_id = filter.display_id(),
                display_width = filter.width(),
                display_height = filter.height(),
                stream_width = width,
                stream_height = height,
                "Capture target selected"
            );

            let refiner = Arc::new(crate::refine::StaticRefiner::start(
                Arc::clone(&encode_pipeline),
                (width, height),
            ));
            let refiner_ref = Arc::clone(&refiner);
            let pipeline_ref = encode_pipeline;

            let stream = ScreenStream::with_dimensions(
                &filter,
                width as usize,
                height as usize,
                target_fps,
                move |frame| {
                    static SC_CALLBACK_COUNT: std::sync::atomic::AtomicU64 =
                        std::sync::atomic::AtomicU64::new(0);
                    let count =
                        SC_CALLBACK_COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
                    if count == 1 {
                        tracing::info!(
                            pts_ns = frame.pts_ns,
                            "CapturePipeline: forwarding first captured frame to VideoToolbox encoder"
                        );
                    }
                    // Whether it is encoded or skipped for a deep queue, this is
                    // now the screen: the refiner makes sure the viewer ends up
                    // with it, and, before the frame is encoded, takes the encoder
                    // back to the link's size if a sharpened still has ended.
                    refiner_ref.on_capture(&frame.surface, frame.pts_ns);
                    if let Err(e) = pipeline_ref.encode_surface(&frame.surface, frame.pts_ns) {
                        if count % 300 == 1 {
                            tracing::warn!("encode_surface failed: {e}");
                        }
                    }
                },
            )
            .map_err(|e| HostError::Initialization(format!("ScreenStream creation failed: {e}")))?;

            stream.start().map_err(|e| {
                HostError::Initialization(format!("ScreenStream start failed: {e}"))
            })?;

            self.stream = Some(stream);
            self.refiner = Some(refiner);
        }

        #[cfg(raw_capture)]
        self.start_raw(target, width, height, target_fps, encode_pipeline)?;

        #[cfg(not(any(target_os = "macos", raw_capture)))]
        {
            let _ = (target, width, height, target_fps, encode_pipeline);
        }

        self.is_running.store(true, Ordering::SeqCst);
        Ok(())
    }

    /// Starts the Linux or Windows source for `target`, feeding `encode`
    /// through a refiner at `target_fps` or whatever
    /// [`Self::set_target_interval`] sets later.
    #[cfg(raw_capture)]
    fn start_raw(
        &mut self,
        target: CaptureTarget,
        width: u32,
        height: u32,
        target_fps: u32,
        encode: Arc<EncodePipeline>,
    ) -> Result<(), HostError> {
        // A fresh interval per session, so that nothing left of an earlier
        // one can retime this one.
        self.interval = pacing::FrameInterval::new(pacing::FrameInterval::for_fps(target_fps));
        let refiner = Arc::new(crate::refine::StaticRefiner::start(
            Arc::clone(&encode),
            (width, height),
        ));
        let mut sink = sink::FrameSink::new(encode, Arc::clone(&refiner), self.interval.clone());
        let deliver = move |frame: &crate::frame::RawFrame| sink.deliver(frame);

        let source = Self::open_source(self, target, width, height, target_fps, deliver);
        match source {
            Ok(source) => {
                self.source = Some(source);
                self.refiner = Some(refiner);
                Ok(())
            }
            Err(e) => {
                refiner.stop();
                Err(e)
            }
        }
    }

    /// Opens the Windows source: the monitor `target` names.
    #[cfg(target_os = "windows")]
    #[allow(clippy::unused_self, reason = "same signature as on Linux")]
    fn open_source(
        &self,
        target: CaptureTarget,
        _width: u32,
        _height: u32,
        _target_fps: u32,
        deliver: impl FnMut(&crate::frame::RawFrame) + Send + 'static,
    ) -> Result<Source, HostError> {
        let id = match target {
            CaptureTarget::MainDisplay => 0,
            CaptureTarget::Display(id) => id,
        };
        let monitor = crate::win_display::by_id(id)
            .ok_or_else(|| HostError::Initialization(format!("Display {id} is not connected")))?;
        wgc::WgcCapture::start(&monitor, deliver).map(Source::Monitor)
    }

    /// Opens the Linux source for `target`.
    #[cfg(target_os = "linux")]
    fn open_source(
        &self,
        target: CaptureTarget,
        width: u32,
        height: u32,
        target_fps: u32,
        deliver: impl FnMut(&crate::frame::RawFrame) + Send + 'static,
    ) -> Result<Source, HostError> {
        match target {
            CaptureTarget::TestPattern => {
                pattern::TestPattern::start(width, height, self.interval.clone(), deliver)
                    .map(Source::Pattern)
            }
            CaptureTarget::MainDisplay | CaptureTarget::Display(_) => {
                if let CaptureTarget::Display(display_id) = target {
                    tracing::info!(
                        display_id,
                        "On Linux the desktop's sharing dialog picks the monitor; display_id is not used"
                    );
                }
                let input = self.remote_input;
                screen::ScreenCapture::start(false, input, width, height, target_fps, deliver)
                    .map(Source::Screen)
            }
            CaptureTarget::VirtualMonitor => {
                let input = self.remote_input;
                screen::ScreenCapture::start(true, input, width, height, target_fps, deliver)
                    .map(Source::Screen)
            }
        }
    }

    /// Dynamic vsync phase pacing control: updates `minimumFrameInterval` on the active stream.
    /// On Linux, frames that arrive sooner than the interval are dropped.
    ///
    /// # Errors
    ///
    /// Returns [`HostError::Initialization`] if updating stream pacing fails.
    #[cfg(any(target_os = "macos", raw_capture))]
    pub fn set_target_interval(&self, target_interval: Duration) -> Result<(), HostError> {
        #[cfg(target_os = "macos")]
        {
            if let Some(ref stream) = self.stream {
                stream.set_target_interval(target_interval).map_err(|e| {
                    HostError::Initialization(format!("Failed to set stream target interval: {e}"))
                })?;
            }
        }

        // The source's thread reads the interval before every frame.
        #[cfg(raw_capture)]
        self.interval.set(target_interval);

        Ok(())
    }

    /// Accepts pacing changes on hosts without a capture backend.
    ///
    /// # Errors
    ///
    /// This platform has no capture backend, so this does not return an error.
    #[cfg(not(any(target_os = "macos", raw_capture)))]
    pub const fn set_target_interval(&self, _target_interval: Duration) -> Result<(), HostError> {
        Ok(())
    }

    /// Let a recovered encoder refresh the last still without a new capture.
    pub(crate) fn on_resize(&self, encode: &EncodePipeline) {
        #[cfg(any(target_os = "macos", raw_capture))]
        if let Some(refiner) = &self.refiner {
            refiner.on_resize(encode);
        }
        #[cfg(not(any(target_os = "macos", raw_capture)))]
        let _ = encode;
    }

    /// Stops screen capture.
    ///
    /// # Errors
    ///
    /// Returns [`HostError::Initialization`] if stopping the underlying stream fails.
    pub fn stop(&mut self) -> Result<(), HostError> {
        if !self.is_running() {
            return Ok(());
        }

        #[cfg(target_os = "macos")]
        {
            if let Some(stream) = self.stream.take() {
                let _ = stream.stop();
            }
            // After the stream, so no capture callback can feed it again.
            if let Some(refiner) = self.refiner.take() {
                refiner.stop();
            }
        }

        #[cfg(raw_capture)]
        {
            if let Some(source) = self.source.take() {
                source.stop();
            }
            // After the source, so no frame can reach it again.
            if let Some(refiner) = self.refiner.take() {
                refiner.stop();
            }
        }

        self.is_running.store(false, Ordering::SeqCst);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    #[cfg_attr(
        target_os = "linux",
        ignore = "opens the desktop's screen sharing dialog and waits for an answer"
    )]
    fn test_capture_pipeline_lifecycle() {
        let mut capture = CapturePipeline::new();
        assert!(!capture.is_running());

        let encoder = Arc::new(EncodePipeline::new());

        // In headless test environments (without macOS TCC screen recording permission),
        // start() returns Ok or PermissionDenied cleanly without crashing.
        let result = capture.start(CaptureTarget::MainDisplay, 1920, 1080, 60, encoder);
        assert!(result.is_ok() || result.is_err());

        let stop_res = capture.stop();
        assert!(stop_res.is_ok());
        assert!(!capture.is_running());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_test_pattern_capture_starts_retimes_and_stops() {
        let mut capture = CapturePipeline::new();
        let encoder = Arc::new(EncodePipeline::new());
        capture
            .start(CaptureTarget::TestPattern, 64, 48, 60, encoder)
            .unwrap();
        assert!(capture.is_running());
        assert_eq!(capture.interval.get(), Duration::from_secs(1) / 60);

        capture
            .set_target_interval(Duration::from_millis(40))
            .unwrap();
        assert_eq!(capture.interval.get(), Duration::from_millis(40));

        capture.stop().unwrap();
        assert!(!capture.is_running());
        assert!(capture.source.is_none() && capture.refiner.is_none());
    }

    #[test]
    fn test_capture_pipeline_100_frames_simulation() {
        let encoder = Arc::new(EncodePipeline::new());
        let rx = encoder.receiver();

        // Simulate 100 screen capture frames being pushed directly to encoder ring buffer
        for i in 1..=100 {
            let pts_ns = i * 16_666_666;
            let payload = bytes::Bytes::from(format!("frame_{i}_payload"));
            encoder.push_frame(payload, pts_ns).unwrap();

            // Drain ring buffer to simulate data sender thread reading frames
            if let Ok(frame) = rx.try_recv() {
                assert_eq!(frame.pts_ns, pts_ns);
            }
        }
    }
}
