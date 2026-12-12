//! Re-encoding the screen once it goes still.
//!
//! `ScreenCaptureKit` only delivers a frame when something on screen changes,
//! and the encoder only ever sees what it is given. On a slow link the frames
//! of a scroll are coded coarsely to fit the bitrate, and when the scroll
//! stops the last of them stays on the viewer's screen exactly as coarse as it
//! was coded — blurry text, indefinitely, on a desktop that is now perfectly
//! still. Worse, if capture skipped the final frames of the scroll because the
//! send queue was deep, the viewer is left showing a frame that is not even
//! the current content.
//!
//! The second case is common, and not only because of capture skipping. On a
//! slow link the low-latency rate controller codes a big change — a scroll, a
//! window switch — as one large frame and then *drops* the frames after it
//! until its budget recovers: on a 2 Mbps link a full-screen change of 1080p
//! text came out as one 66-148 KB frame followed by six of eight frames
//! dropped. If the screen stops moving inside that window, the frame that
//! shows where it stopped is one of the dropped ones.
//!
//! [`StaticRefiner`] keeps the newest captured surface and, once the screen
//! has been still for a moment, hands it to the encoder again until the
//! passes stop adding detail. The first guarantees the viewer ends on the
//! current screen; the rest spend the now-idle link on the detail the motion
//! frames could not afford. Each pass codes the residual left by the last, so
//! the picture converges: measured at 2 Mbps on 1080p HEVC text, 41 dB PSNR
//! after two passes and 47.5 dB after thirteen, when the passes have shrunk to
//! a few hundred bytes. A still screen costs nothing once the passes are done.
//!
//! The next frame of motion waits behind whatever pass is in flight, and the
//! passes after the first couple are the large ones. So only
//! [`QUICK_PASSES`] run as soon as the screen stops; the rest wait until it
//! has been still for [`MORE_PASSES_AFTER`], long enough that someone is
//! reading rather than pausing mid-scroll.
//!
//! The encoder may also run below the display's resolution (see
//! [`crate::scale`]: on a slow link with `--smooth`, or while the link is
//! unstable), and no number of passes brings back pixels that were never
//! encoded: text stays soft however long the screen is still. So once
//! the screen has settled, the refiner moves the encoder up to the display's
//! native size for one full-resolution keyframe and a couple of refinement
//! passes ([`plan_sharpen`]), and drops back to the link's size as soon as the
//! screen moves again ([`MotionDetector`]).
//!
//! Linux is no different: a compositor sends a `PipeWire` screencast frame
//! only when the screen changed, and capture drops frames that come sooner
//! than the viewer can show them. There the refiner holds the newest frame in
//! system memory instead of a surface.

use std::time::{Duration, Instant};

/// Stillness before the first re-encode pass.
pub const FIRST_PASS_AFTER: Duration = Duration::from_millis(60);

/// Time between re-encode passes.
///
/// After a large frame the low-latency rate controller drops every frame
/// until its budget has recovered — after a full-screen change on a 2 Mbps
/// link, most of a second. Passes are spaced so that a run of them spans that.
pub const PASS_SPACING: Duration = Duration::from_millis(100);

/// A pass that comes out smaller than this much link time at the current
/// bitrate added little detail.
///
/// Measured at 1.5-4 Mbps on 1080p text, HEVC and H.264: two such passes in a
/// row came within 0.1 dB of where the picture converges.
pub const SETTLED_LINK_TIME: Duration = Duration::from_millis(20);

/// Small passes in a row (see [`SETTLED_LINK_TIME`]) that end the refinement.
pub const SETTLED_PASSES: u32 = 2;

/// Most passes that come out of the encoder per still screen, converged or
/// not. At 1.5 Mbps a 1080p page takes about twenty.
pub const MAX_PASSES: u32 = 24;

/// Passes tried before giving up, whether or not they came out.
pub const MAX_ATTEMPTS: u32 = 40;

/// Passes that run as soon as the screen goes still. The first makes sure the
/// viewer ends on the current screen; together they are small enough not to
/// hold up the next motion for long.
pub const QUICK_PASSES: u32 = 2;

/// Stillness before refining past [`QUICK_PASSES`].
///
/// The later passes are larger: measured at 1.5-2 Mbps on 1080p text, the
/// largest took 206-366 ms of link against 83-151 ms for the first two, and
/// a frame of motion that comes along meanwhile waits for it.
pub const MORE_PASSES_AFTER: Duration = Duration::from_secs(1);

/// Send-queue depth above which a pass waits: the link is still busy with
/// real frames, and a pass would only queue behind them.
pub const MAX_QUEUE: Duration = Duration::from_millis(10);

/// Stillness before the encoder is moved up to the display's native size.
///
/// Short enough to feel like the picture sharpening as soon as you stop. A
/// pause between keystrokes or mid-read can still start one; that costs a
/// keyframe and is undone by [`MotionDetector`] when the screen moves again.
pub const SHARPEN_AFTER: Duration = Duration::from_millis(200);

/// Minimum time at the link's size after moving, before sharpening again.
pub const SHARPEN_COOLDOWN: Duration = Duration::from_secs(2);

/// Longest a full-resolution keyframe may take to drain at the current
/// bitrate. A text-heavy desktop keyframe measures about half a bit per pixel.
pub const MAX_SHARPEN_DRAIN: Duration = Duration::from_millis(1200);

/// Captures within [`MOTION_WINDOW`] that count as the screen moving again.
pub const MOTION_FRAMES: usize = 4;

/// See [`MOTION_FRAMES`].
pub const MOTION_WINDOW: Duration = Duration::from_millis(300);

/// Approximate size of a full-resolution desktop keyframe, in bits per pixel.
const KEYFRAME_BITS_PER_PIXEL: f64 = 0.5;

/// Whether a native-size keyframe can drain in a tolerable time at
/// `bitrate_kbps`.
#[must_use]
pub fn sharpen_affordable(native: (u32, u32), bitrate_kbps: u32) -> bool {
    if bitrate_kbps == 0 {
        return false;
    }
    let bits = f64::from(native.0) * f64::from(native.1) * KEYFRAME_BITS_PER_PIXEL;
    bits / (f64::from(bitrate_kbps) * 1_000.0) <= MAX_SHARPEN_DRAIN.as_secs_f64()
}

/// What the refiner should do about sharpening.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SharpenPlan {
    /// Sharpen now.
    Now,
    /// Sharpen at this time if nothing changes.
    At(Instant),
    /// Nothing to do until the screen changes.
    Never,
}

/// Decides whether and when to move the encoder up to `native`.
///
/// `encoded` is the size the encoder runs at, `captured` when the screen last
/// changed and `last_restore` when the encoder last went back down.
#[must_use]
pub fn plan_sharpen(
    now: Instant,
    encoded: (u32, u32),
    native: (u32, u32),
    bitrate_kbps: u32,
    captured: Instant,
    last_restore: Option<Instant>,
) -> SharpenPlan {
    if encoded.0 >= native.0 && encoded.1 >= native.1 {
        return SharpenPlan::Never;
    }
    if !sharpen_affordable(native, bitrate_kbps) {
        return SharpenPlan::Never;
    }
    let mut ready = captured + SHARPEN_AFTER;
    if let Some(at) = last_restore {
        ready = ready.max(at + SHARPEN_COOLDOWN);
    }
    if now >= ready {
        SharpenPlan::Now
    } else {
        SharpenPlan::At(ready)
    }
}

/// Tells a screen that is moving from one that merely changed.
///
/// A blinking cursor or a clock produces an isolated capture now and then;
/// scrolling, dragging and video produce a run of them. Only a run is allowed
/// to undo a sharpened picture.
#[derive(Debug, Default)]
pub struct MotionDetector {
    recent: std::collections::VecDeque<Instant>,
}

impl MotionDetector {
    /// Records a capture at `now`; returns whether the screen is moving.
    pub fn on_capture(&mut self, now: Instant) -> bool {
        self.recent.push_back(now);
        while self
            .recent
            .front()
            .is_some_and(|&t| now.saturating_duration_since(t) > MOTION_WINDOW)
        {
            self.recent.pop_front();
        }
        self.recent.len() >= MOTION_FRAMES
    }
}

/// Whether a pass of `bytes` at `bitrate_kbps` added little detail (see
/// [`SETTLED_LINK_TIME`]).
#[must_use]
pub fn settled_pass(bytes: usize, bitrate_kbps: u32) -> bool {
    let link_ms = u64::try_from(SETTLED_LINK_TIME.as_millis()).unwrap_or(u64::MAX);
    let bits = u64::try_from(bytes).unwrap_or(u64::MAX).saturating_mul(8);
    bits < u64::from(bitrate_kbps).saturating_mul(link_ms)
}

/// When the next re-encode pass is due.
#[derive(Debug, Default)]
pub struct RefineSchedule {
    captured: Option<Instant>,
    landed: u32,
    settled: u32,
    attempts_left: u32,
    next_at: Option<Instant>,
    /// The last pass used the smaller encoder. Keep its source for recovery.
    below_native: bool,
}

impl RefineSchedule {
    /// The screen changed at `now`: start over.
    pub fn on_capture(&mut self, now: Instant) {
        self.captured = Some(now);
        self.landed = 0;
        self.settled = 0;
        self.attempts_left = MAX_ATTEMPTS;
        self.next_at = Some(now + FIRST_PASS_AFTER);
        self.below_native = false;
    }

    /// Restart once for the new encoder even if the desktop is still idle.
    fn on_native_return(&mut self, now: Instant) -> bool {
        if !self.below_native {
            return false;
        }
        self.on_capture(now);
        true
    }

    /// When the next pass is due, or `None` once done.
    #[must_use]
    pub const fn next_at(&self) -> Option<Instant> {
        self.next_at
    }

    /// Passes that have come out of the encoder since the screen last changed.
    #[must_use]
    pub const fn landed(&self) -> u32 {
        self.landed
    }

    /// Whether a pass should run at `now`, consuming an attempt if so. A due
    /// pass waits another [`PASS_SPACING`] while `link_busy`.
    pub fn take_pass(&mut self, now: Instant, link_busy: bool, below_native: bool) -> bool {
        match self.next_at {
            Some(at) if now >= at => {}
            _ => return false,
        }
        if link_busy {
            self.next_at = Some(now + PASS_SPACING);
            return false;
        }
        self.below_native = below_native;
        self.attempts_left = self.attempts_left.saturating_sub(1);
        self.next_at = (self.attempts_left > 0).then(|| now + PASS_SPACING);
        true
    }

    /// The last pass came out of the encoder, `bytes` long at `bitrate_kbps`,
    /// rather than being dropped. Done once [`SETTLED_PASSES`] of them in a
    /// row added little, or [`MAX_PASSES`] came out; after [`QUICK_PASSES`],
    /// the next waits for [`MORE_PASSES_AFTER`] of stillness.
    pub fn on_landed(&mut self, bytes: usize, bitrate_kbps: u32) {
        self.landed += 1;
        self.settled = if settled_pass(bytes, bitrate_kbps) {
            self.settled + 1
        } else {
            0
        };
        if self.settled >= SETTLED_PASSES || self.landed >= MAX_PASSES {
            self.next_at = None;
        } else if self.landed == QUICK_PASSES {
            if let Some(captured) = self.captured {
                self.next_at = self.next_at.map(|at| at.max(captured + MORE_PASSES_AFTER));
            }
        }
    }
}

#[cfg(any(target_os = "macos", raw_capture))]
pub use refiner::StaticRefiner;

/// What the refiner keeps of the newest capture, and how a pass hands it to
/// the encoder again.
#[cfg(target_os = "macos")]
mod still {
    use renderd_vt_sys::{HeldSurface, IoSurface};

    use crate::encode::{EncodePipeline, Submitted};
    use crate::error::HostError;

    /// A capture as the capture callback delivers it.
    pub type Captured = IoSurface;

    /// What one pass encodes.
    pub type Pass = IoSurface;

    /// The newest captured surface, held so the capture pool leaves it alone.
    pub struct Still(HeldSurface);

    impl Still {
        pub fn hold(surface: &IoSurface) -> Self {
            Self(HeldSurface::new(surface.clone()))
        }

        /// The surface for a pass, taken while the state is locked and
        /// encoded after it is released.
        pub fn pass(&self) -> Pass {
            self.0.surface().clone()
        }
    }

    pub fn submit(
        encode: &EncodePipeline,
        pass: &Pass,
        pts_ns: i64,
    ) -> Result<Submitted, HostError> {
        encode.submit(pass, pts_ns)
    }
}

/// What the refiner keeps of the newest capture, and how a pass hands it to
/// the encoder again.
#[cfg(raw_capture)]
mod still {
    use crate::encode::{EncodePipeline, Submitted};
    use crate::error::HostError;
    use crate::frame::RawFrame;

    /// A capture as the capture thread delivers it.
    pub type Captured = RawFrame;

    /// What one pass encodes.
    pub type Pass = RawFrame;

    /// The newest captured frame. It shares the frame's pixels rather than
    /// copying them, and the capture pool only reuses that memory once this
    /// lets go of it.
    pub struct Still(RawFrame);

    impl Still {
        pub fn hold(frame: &RawFrame) -> Self {
            Self(frame.clone())
        }

        /// The frame for a pass, taken while the state is locked and encoded
        /// after it is released.
        pub fn pass(&self) -> Pass {
            self.0.clone()
        }
    }

    pub fn submit(
        encode: &EncodePipeline,
        pass: &Pass,
        pts_ns: i64,
    ) -> Result<Submitted, HostError> {
        encode.submit_frame(&RawFrame {
            pts_ns,
            ..pass.clone()
        })
    }
}

#[cfg(any(target_os = "macos", raw_capture))]
mod refiner {
    use std::sync::{Arc, Condvar, Mutex, PoisonError};
    use std::thread::JoinHandle;
    use std::time::Instant;

    use super::still::{self, Captured, Still};
    use super::{plan_sharpen, MotionDetector, RefineSchedule, SharpenPlan, MAX_QUEUE};
    use crate::encode::{EncodePipeline, Submitted};

    /// The newest capture, held until its passes have run.
    struct Latest {
        still: Still,
        pts_ns: i64,
        captured: Instant,
    }

    #[derive(Default)]
    struct State {
        latest: Option<Latest>,
        schedule: RefineSchedule,
        /// The encoder's output count when the last pass was submitted.
        pending: Option<u64>,
        motion: MotionDetector,
        /// The display's size: what a sharpened picture is encoded at.
        native: (u32, u32),
        /// Whether the current still screen has already been sharpened.
        sharpen_done: bool,
        /// When the encoder last went back down from a sharpened size.
        last_restore: Option<Instant>,
        stop: bool,
    }

    #[derive(Default)]
    struct Shared {
        state: Mutex<State>,
        wake: Condvar,
    }

    /// Re-encodes the newest capture a few times once the screen goes
    /// still (see the module documentation).
    pub struct StaticRefiner {
        encode: Arc<EncodePipeline>,
        shared: Arc<Shared>,
        thread: Mutex<Option<JoinHandle<()>>>,
    }

    impl std::fmt::Debug for StaticRefiner {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("StaticRefiner").finish_non_exhaustive()
        }
    }

    impl StaticRefiner {
        /// Starts the refiner thread feeding `encode`. `native` is the size of
        /// the captures, which a sharpened picture is encoded at.
        #[must_use]
        pub fn start(encode: Arc<EncodePipeline>, native: (u32, u32)) -> Self {
            let shared = Arc::new(Shared::default());
            shared
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .native = native;
            let worker = Arc::clone(&shared);
            let worker_encode = Arc::clone(&encode);
            let thread = std::thread::Builder::new()
                .name("renderd-refine".into())
                .spawn(move || run(&worker, &worker_encode))
                .ok();
            Self {
                encode,
                shared,
                thread: Mutex::new(thread),
            }
        }

        /// Records a fresh capture, whether or not it was encoded.
        ///
        /// Call this *before* submitting the capture: if the screen has started
        /// moving again after a sharpened still, the encoder goes back to the
        /// link's size here, so that the frame is encoded at it.
        pub fn on_capture(&self, captured: &Captured, pts_ns: i64) {
            let now = Instant::now();
            let latest = Latest {
                still: Still::hold(captured),
                pts_ns,
                captured: now,
            };
            let mut state = self
                .shared
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            state.latest = Some(latest);
            state.schedule.on_capture(now);
            state.pending = None;
            state.sharpen_done = false;
            let moving = state.motion.on_capture(now);
            let restore = moving && self.encode.is_sharpened();
            if restore {
                state.last_restore = Some(now);
            }
            drop(state);
            if restore {
                if let Err(e) = self.encode.restore_size() {
                    tracing::warn!("could not leave the sharpened size: {e}");
                }
            }
            self.shared.wake.notify_one();
        }

        /// A resize can finish after the session that requested it has ended.
        pub(crate) fn on_resize(&self, encode: &EncodePipeline) {
            if !std::ptr::eq(self.encode.as_ref(), encode) {
                return;
            }
            let mut state = self
                .shared
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if !state.stop
                && state.latest.is_some()
                && encode.encoded_size() == Some(state.native)
                && state.schedule.on_native_return(Instant::now())
            {
                state.pending = None;
                drop(state);
                self.shared.wake.notify_one();
            }
        }

        /// Stops the thread and releases the held capture.
        pub fn stop(&self) {
            {
                let mut state = self
                    .shared
                    .state
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                state.stop = true;
                state.latest = None;
            }
            self.shared.wake.notify_one();
            let handle = self
                .thread
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            if let Some(handle) = handle {
                let _ = handle.join();
            }
        }
    }

    impl Drop for StaticRefiner {
        fn drop(&mut self) {
            self.stop();
        }
    }

    /// Whether the settled screen should be re-encoded at the display's size.
    fn sharpen_wanted(state: &State, encode: &EncodePipeline, now: Instant) -> SharpenPlan {
        let (Some(latest), Some(encoded)) = (state.latest.as_ref(), encode.encoded_size()) else {
            return SharpenPlan::Never;
        };
        if state.sharpen_done || encode.is_sharpened() || state.native == (0, 0) {
            return SharpenPlan::Never;
        }
        plan_sharpen(
            now,
            encoded,
            state.native,
            encode.current_bitrate(),
            latest.captured,
            state.last_restore,
        )
    }

    fn run(shared: &Shared, encode: &EncodePipeline) {
        let mut passes: u64 = 0;
        let mut state = shared.state.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if state.stop {
                break;
            }
            if let Some(before) = state.pending {
                if encode.frames_output() > before {
                    state.pending = None;
                    state
                        .schedule
                        .on_landed(encode.last_frame_bytes(), encode.current_bitrate());
                    if state.schedule.next_at().is_none() {
                        tracing::debug!(
                            passes = state.schedule.landed(),
                            last_bytes = encode.last_frame_bytes(),
                            "Still screen refined"
                        );
                    }
                }
            }
            let now = Instant::now();
            // A full-resolution keyframe supersedes the low-resolution passes, so
            // while one is coming they are held back rather than queued ahead of it.
            match sharpen_wanted(&state, encode, now) {
                SharpenPlan::Now => {
                    state.sharpen_done = true;
                    let native = state.native;
                    drop(state);
                    let landed = match encode.sharpen(native) {
                        Ok(changed) => changed,
                        Err(e) => {
                            tracing::debug!("sharpen failed: {e}");
                            false
                        }
                    };
                    state = shared.state.lock().unwrap_or_else(PoisonError::into_inner);
                    if landed {
                        // The new session starts with a keyframe of the still
                        // screen, then refines it like any other.
                        state.schedule.on_capture(Instant::now());
                        state.pending = None;
                    }
                    continue;
                }
                SharpenPlan::At(at) => {
                    state = shared
                        .wake
                        .wait_timeout(state, at.saturating_duration_since(now))
                        .unwrap_or_else(PoisonError::into_inner)
                        .0;
                    continue;
                }
                SharpenPlan::Never => {}
            }
            match state.schedule.next_at() {
                None => {
                    // An idle desktop may never deliver another capture. If the
                    // keyframe was unaffordable, keep this one until recovery.
                    if !state.schedule.below_native {
                        state.latest = None;
                    }
                    state = shared
                        .wake
                        .wait(state)
                        .unwrap_or_else(PoisonError::into_inner);
                    continue;
                }
                Some(at) if now < at => {
                    state = shared
                        .wake
                        .wait_timeout(state, at - now)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0;
                    continue;
                }
                Some(_) => {}
            }

            let busy = encode.link().queue_delay(encode.current_bitrate()) > MAX_QUEUE;
            let below_native = encode.encoded_size() != Some(state.native);
            if !state.schedule.take_pass(now, busy, below_native) {
                continue;
            }
            let Some(latest) = state.latest.as_ref() else {
                continue;
            };
            let pass = latest.still.pass();
            let elapsed = now.saturating_duration_since(latest.captured);
            let pts_ns = latest
                .pts_ns
                .saturating_add(i64::try_from(elapsed.as_nanos()).unwrap_or(i64::MAX));
            let before = encode.frames_output();
            state.pending = Some(before);
            drop(state);

            match still::submit(encode, &pass, pts_ns) {
                Ok(Submitted::Encoded) => {
                    passes += 1;
                    if passes <= 3 || passes % 500 == 0 {
                        tracing::debug!(passes, "Re-encoded the still screen");
                    }
                }
                Ok(Submitted::Skipped) => {}
                Err(e) => tracing::debug!("re-encode pass failed: {e}"),
            }
            state = shared.state.lock().unwrap_or_else(PoisonError::into_inner);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pass sizes measured with `quality_probe` at 2 Mbps, 1080p HEVC text,
    /// after a scroll: big passes while detail is still arriving, small ones
    /// in between, then a run of small ones once the picture has converged.
    const MEASURED_2MBPS: [usize; 16] = [
        10_600, 53_200, 1_100, 8_700, 61_400, 2_700, 19_000, 6_400, 35_700, 2_800, 5_500, 3_200,
        2_500, 1_800, 1_300, 900,
    ];

    #[test]
    fn test_passes_run_until_the_picture_converges() {
        let mut schedule = RefineSchedule::default();
        let t0 = Instant::now();
        assert!(
            !schedule.take_pass(t0, false, false),
            "nothing captured yet"
        );
        schedule.on_capture(t0);
        assert!(!schedule.take_pass(t0 + Duration::from_millis(30), false, false));

        let mut at = t0 + FIRST_PASS_AFTER;
        // The encoder drops the first two passes while it repays a big frame.
        for _ in 0..2 {
            assert!(schedule.take_pass(at, false, false));
            at += PASS_SPACING;
        }
        let mut landed = 0;
        while let Some(due) = schedule.next_at() {
            at = at.max(due);
            assert!(schedule.take_pass(at, false, false));
            if landed == QUICK_PASSES as usize {
                assert_eq!(
                    at,
                    t0 + MORE_PASSES_AFTER,
                    "the large passes wait for a reader"
                );
            }
            schedule.on_landed(MEASURED_2MBPS[landed], 2_000);
            landed += 1;
            at += PASS_SPACING;
        }
        assert_eq!(landed, 13, "the 3.2 KB and 2.5 KB passes in a row end it");
        assert!(!schedule.take_pass(at + Duration::from_secs(1), false, false));
    }

    #[test]
    fn test_quick_passes_that_settle_end_it_without_waiting() {
        let mut schedule = RefineSchedule::default();
        let t0 = Instant::now();
        schedule.on_capture(t0);
        // A keystroke: the passes have almost nothing left to add.
        schedule.on_landed(900, 2_000);
        schedule.on_landed(700, 2_000);
        assert!(schedule.next_at().is_none());
    }

    #[test]
    fn settled_low_resolution_still_gets_a_native_pass_without_another_capture() {
        let mut schedule = RefineSchedule::default();
        let t0 = Instant::now();
        let native = (3840, 2160);
        schedule.on_capture(t0);
        let recovered = t0 + Duration::from_secs(1);
        assert_eq!(
            plan_sharpen(recovered, (960, 544), native, 1_500, t0, None),
            SharpenPlan::Never
        );
        for _ in 0..SETTLED_PASSES {
            let due = schedule.next_at().unwrap();
            assert!(schedule.take_pass(due, false, true));
            schedule.on_landed(700, 1_500);
        }
        assert!(schedule.next_at().is_none());
        assert!(schedule.below_native);
        assert!(schedule.on_native_return(recovered));
        assert!(!schedule.on_native_return(recovered));
        assert!(schedule.take_pass(recovered + FIRST_PASS_AFTER, false, false));
        assert!(!schedule.below_native);
    }

    #[test]
    fn test_one_small_pass_does_not_end_the_refinement() {
        let mut schedule = RefineSchedule::default();
        let t0 = Instant::now();
        schedule.on_capture(t0);
        schedule.on_landed(1_100, 2_000);
        schedule.on_landed(8_700, 2_000);
        schedule.on_landed(2_700, 2_000);
        assert!(schedule.next_at().is_some());
    }

    #[test]
    fn test_passes_are_capped_even_if_they_never_settle() {
        let mut schedule = RefineSchedule::default();
        let t0 = Instant::now();
        schedule.on_capture(t0);
        for _ in 1..MAX_PASSES {
            schedule.on_landed(50_000, 2_000);
        }
        assert!(schedule.next_at().is_some());
        schedule.on_landed(50_000, 2_000);
        assert!(schedule.next_at().is_none());
    }

    #[test]
    fn test_settled_pass_scales_with_the_bitrate() {
        // 20 ms of link: 5 KB at 2 Mbps, 10 KB at 4 Mbps.
        assert!(settled_pass(4_999, 2_000));
        assert!(!settled_pass(5_000, 2_000));
        assert!(settled_pass(9_999, 4_000));
        assert!(!settled_pass(1, 0));
    }

    #[test]
    fn test_attempts_are_bounded() {
        let mut schedule = RefineSchedule::default();
        let t0 = Instant::now();
        schedule.on_capture(t0);
        let mut at = t0 + FIRST_PASS_AFTER;
        for _ in 0..MAX_ATTEMPTS {
            assert!(schedule.take_pass(at, false, false));
            at += PASS_SPACING;
        }
        assert!(schedule.next_at().is_none());
    }

    #[test]
    fn test_a_new_capture_restarts_the_passes() {
        let mut schedule = RefineSchedule::default();
        let t0 = Instant::now();
        schedule.on_capture(t0);
        assert!(schedule.take_pass(t0 + FIRST_PASS_AFTER, false, false));
        let t1 = t0 + Duration::from_millis(70);
        schedule.on_capture(t1);
        assert_eq!(schedule.next_at(), Some(t1 + FIRST_PASS_AFTER));
    }

    #[test]
    fn test_busy_link_postpones_without_using_an_attempt() {
        let mut schedule = RefineSchedule::default();
        let t0 = Instant::now();
        schedule.on_capture(t0);
        let due = t0 + FIRST_PASS_AFTER;
        assert!(!schedule.take_pass(due, true, false));
        assert_eq!(schedule.next_at(), Some(due + PASS_SPACING));
        let mut at = due + PASS_SPACING;
        for _ in 0..MAX_ATTEMPTS {
            assert!(schedule.take_pass(at, false, false));
            at += PASS_SPACING;
        }
    }

    fn at(base: Instant, ms: u64) -> Instant {
        base + Duration::from_millis(ms)
    }

    #[test]
    fn test_sharpen_waits_for_stillness_then_goes() {
        let t0 = Instant::now();
        let low = (960, 544);
        let native = (1920, 1080);
        assert_eq!(
            plan_sharpen(at(t0, 100), low, native, 3_000, t0, None),
            SharpenPlan::At(t0 + SHARPEN_AFTER)
        );
        assert_eq!(
            plan_sharpen(at(t0, 600), low, native, 3_000, t0, None),
            SharpenPlan::Now
        );
    }

    #[test]
    fn test_sharpen_not_needed_at_native_size() {
        let t0 = Instant::now();
        assert_eq!(
            plan_sharpen(at(t0, 900), (1920, 1080), (1920, 1080), 3_000, t0, None),
            SharpenPlan::Never
        );
    }

    #[test]
    fn test_sharpen_skipped_when_the_keyframe_would_clog_the_link() {
        // ~1 Mbit of keyframe on a 500 kbps link is two seconds of queue.
        assert!(!sharpen_affordable((1920, 1080), 500));
        assert!(sharpen_affordable((1920, 1080), 1_500));
        assert!(sharpen_affordable((1920, 1080), 3_000));
        assert!(!sharpen_affordable((1920, 1080), 0));
    }

    #[test]
    fn test_sharpen_cools_down_after_returning_to_the_link_size() {
        let t0 = Instant::now();
        let restored = at(t0, 1_000);
        assert_eq!(
            plan_sharpen(
                at(t0, 1_700),
                (960, 544),
                (1920, 1080),
                3_000,
                at(t0, 1_000),
                Some(restored)
            ),
            SharpenPlan::At(restored + SHARPEN_COOLDOWN)
        );
    }

    #[test]
    fn test_isolated_captures_are_not_motion() {
        let mut motion = MotionDetector::default();
        let t0 = Instant::now();
        // A blinking cursor: one capture every half second.
        for i in 0..10 {
            assert!(!motion.on_capture(at(t0, i * 500)));
        }
    }

    #[test]
    fn test_a_run_of_captures_is_motion() {
        let mut motion = MotionDetector::default();
        let t0 = Instant::now();
        assert!(!motion.on_capture(at(t0, 0)));
        assert!(!motion.on_capture(at(t0, 16)));
        assert!(!motion.on_capture(at(t0, 33)));
        assert!(motion.on_capture(at(t0, 50)), "four within 300 ms");
    }
}
