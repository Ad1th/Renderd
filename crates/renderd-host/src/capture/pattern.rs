//! A moving test pattern, for running the host without a screen.
//!
//! CI machines and containers have no compositor to capture, but the rest of
//! the pipeline (encoder, network, viewer) still needs frames to work on.
//! The pattern is colour bars that scroll sideways by a fixed step each
//! frame, so every frame differs from the last as real motion would, and a
//! row of black and white cells in the top left corner that spells out the
//! frame's number in binary, so a test at the far end can tell which frame
//! it is looking at. A frame depends only on its number and size: the same
//! number always draws the same picture.

use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use bytes::BytesMut;

use super::pacing::{monotonic_ns, FrameInterval};
use super::pool::FramePool;
use crate::error::HostError;
use crate::frame::{RawFormat, RawFrame};

/// Bars across one period of the pattern, in `BGRx` byte order: white,
/// yellow, cyan, green, magenta, red, blue and black, at the 75% level of
/// broadcast bars.
const BARS: [[u8; 4]; 8] = [
    [191, 191, 191, 255],
    [0, 191, 191, 255],
    [191, 191, 0, 255],
    [0, 191, 0, 255],
    [191, 0, 191, 255],
    [0, 0, 191, 255],
    [191, 0, 0, 255],
    [0, 0, 0, 255],
];

/// Pixels the bars move from one frame to the next.
pub const STEP: usize = 8;

/// Cells in the frame counter, one per bit, most significant first.
pub const COUNTER_BITS: u32 = 32;

const SET: [u8; 4] = [255, 255, 255, 255];
const CLEAR: [u8; 4] = [16, 16, 16, 255];

/// Bytes in a frame of `width` × `height`: four per pixel, rows packed with
/// no padding.
#[must_use]
pub const fn frame_len(width: u32, height: u32) -> usize {
    width as usize * 4 * height as usize
}

/// Side of one counter cell: large enough to survive lossy encoding at
/// common sizes, and at least a pixel.
#[must_use]
pub fn counter_cell(width: u32, height: u32) -> usize {
    (width.min(height) as usize / 48).max(1)
}

/// Draws frame `index` of the pattern at `width` × `height` into `out`,
/// replacing whatever it held. The pixels are `BGRx` with rows of `width * 4`
/// bytes.
pub fn render(index: u64, width: u32, height: u32, out: &mut BytesMut) {
    let cell = counter_cell(width, height);
    let (width, height) = (width as usize, height as usize);
    out.clear();
    if width == 0 || height == 0 {
        return;
    }
    out.reserve(width * 4 * height);

    // Every row of bars is the same, so draw one and repeat it.
    let bar = (width / BARS.len()).max(1);
    let period = bar * BARS.len();
    let shift = usize::try_from(index % period as u64).unwrap_or(0) * STEP % period;
    let mut row = Vec::with_capacity(width * 4);
    for x in 0..width {
        row.extend_from_slice(&BARS[(x + shift) % period / bar]);
    }
    for _ in 0..height {
        out.extend_from_slice(&row);
    }

    // The counter goes over the bars, clipped to the frame.
    let low_bits = index & u64::from(u32::MAX);
    for y in 0..cell.min(height) {
        let line = &mut out[y * width * 4..(y + 1) * width * 4];
        for bit in 0..COUNTER_BITS as usize {
            let set = (low_bits >> (COUNTER_BITS as usize - 1 - bit)) & 1 == 1;
            let colour = if set { SET } else { CLEAR };
            let start = bit * cell;
            for x in start..(start + cell).min(width) {
                line[x * 4..x * 4 + 4].copy_from_slice(&colour);
            }
        }
    }
}

/// Frame rate used while no interval is set.
const FALLBACK_INTERVAL: Duration = Duration::from_nanos(16_666_667);

/// A thread drawing the pattern at the capture rate, in place of the screen.
#[derive(Debug)]
pub struct TestPattern {
    /// Dropping this wakes the thread and tells it to finish.
    stop: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl TestPattern {
    /// Starts drawing `width` × `height` frames, one per `interval` (read
    /// again before every frame), and handing each to `deliver`.
    ///
    /// # Errors
    ///
    /// Returns [`HostError::Initialization`] if the size is empty or the
    /// thread cannot be started.
    pub fn start(
        width: u32,
        height: u32,
        interval: FrameInterval,
        mut deliver: impl FnMut(&RawFrame) + Send + 'static,
    ) -> Result<Self, HostError> {
        if width == 0 || height == 0 {
            return Err(HostError::Initialization(format!(
                "test pattern needs a size, got {width}x{height}"
            )));
        }
        let (stop, stopped) = mpsc::channel::<()>();
        let thread = std::thread::Builder::new()
            .name("renderd-pattern".into())
            .spawn(move || {
                let mut pool = FramePool::default();
                let mut due = Instant::now();
                for index in 0_u64.. {
                    let mut pixels = pool.take(frame_len(width, height));
                    render(index, width, height, &mut pixels);
                    let frame = RawFrame {
                        width,
                        height,
                        stride: width * 4,
                        format: RawFormat::Bgrx,
                        data: pool.lend(pixels),
                        pts_ns: monotonic_ns(),
                    };
                    deliver(&frame);
                    drop(frame);

                    let period = Some(interval.get())
                        .filter(|period| !period.is_zero())
                        .unwrap_or(FALLBACK_INTERVAL);
                    // Keep to the cadence, but after a stall start again from
                    // now rather than drawing a burst to catch up.
                    let now = Instant::now();
                    due = (due + period).max(now);
                    match stopped.recv_timeout(due - now) {
                        Err(RecvTimeoutError::Timeout) => {}
                        Ok(()) | Err(RecvTimeoutError::Disconnected) => break,
                    }
                }
            })
            .map_err(|e| {
                HostError::Initialization(format!("could not start the test pattern: {e}"))
            })?;
        tracing::info!(width, height, "Capturing a generated test pattern");
        Ok(Self {
            stop: Some(stop),
            thread: Some(thread),
        })
    }

    /// Stops the thread and waits for it to finish its frame.
    pub fn stop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for TestPattern {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Reads the frame number back from a frame drawn by [`render`], from the
/// centre of each counter cell. Only the low [`COUNTER_BITS`] bits survive.
#[cfg(test)]
pub fn read_counter(pixels: &[u8], width: u32, height: u32) -> u64 {
    let cell = counter_cell(width, height);
    let row = (cell / 2) * width as usize * 4;
    (0..COUNTER_BITS as usize).fold(0, |value, bit| {
        let x = bit * cell + cell / 2;
        let set = pixels[row + x * 4] > 128;
        (value << 1) | u64::from(set)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draw(index: u64, width: u32, height: u32) -> BytesMut {
        let mut out = BytesMut::new();
        render(index, width, height, &mut out);
        out
    }

    #[test]
    fn test_frame_has_four_bytes_per_pixel() {
        for (width, height) in [(1, 1), (3, 2), (7, 5), (64, 48), (1920, 1080)] {
            assert_eq!(draw(0, width, height).len(), frame_len(width, height));
        }
        assert!(draw(0, 0, 10).is_empty());
    }

    #[test]
    fn test_same_number_draws_the_same_picture() {
        assert_eq!(draw(42, 320, 180), draw(42, 320, 180));
        assert_ne!(draw(42, 320, 180), draw(43, 320, 180));
    }

    #[test]
    fn test_render_replaces_the_buffer_contents() {
        let mut out = BytesMut::from(&[1_u8; 99][..]);
        render(3, 16, 16, &mut out);
        assert_eq!(out, draw(3, 16, 16));
    }

    #[test]
    fn test_bars_scroll_by_a_step_each_frame() {
        // 64 wide: eight bars of eight pixels, so the pattern wraps exactly.
        let (width, height) = (64, 48);
        let below_counter = (counter_cell(width, height) + 1) * width as usize * 4;
        let row = |index| draw(index, width, height)[below_counter..][..64 * 4].to_vec();
        let (before, after) = (row(5), row(6));
        for x in 0..64 {
            let moved = (x + STEP) % 64;
            assert_eq!(after[x * 4..x * 4 + 4], before[moved * 4..moved * 4 + 4]);
        }
    }

    #[test]
    fn test_counter_spells_the_frame_number() {
        for index in [0, 1, 2, 255, 1_000, 123_456, u64::from(u32::MAX)] {
            for (width, height) in [(1920, 1080), (640, 360)] {
                let frame = draw(index, width, height);
                assert_eq!(read_counter(&frame, width, height), index);
            }
        }
        // Past 32 bits the counter wraps.
        let frame = draw(1 << 32 | 9, 640, 360);
        assert_eq!(read_counter(&frame, 640, 360), 9);
    }

    #[test]
    fn test_thread_delivers_numbered_frames_at_the_interval() {
        let (tx, rx) = mpsc::channel();
        let interval = FrameInterval::new(Duration::from_millis(10));
        let mut pattern = TestPattern::start(64, 48, interval, move |frame| {
            let _ = tx.send(frame.clone());
        })
        .unwrap();
        std::thread::sleep(Duration::from_millis(200));
        pattern.stop();

        let frames: Vec<RawFrame> = rx.try_iter().collect();
        assert!(
            (5..=25).contains(&frames.len()),
            "{} frames in 200 ms at 100 fps",
            frames.len()
        );
        for (index, frame) in (0_u64..).zip(&frames) {
            assert!(frame.validate().is_ok());
            assert_eq!((frame.width, frame.height, frame.stride), (64, 48, 256));
            assert_eq!(frame.format, RawFormat::Bgrx);
            assert_eq!(read_counter(&frame.data, 64, 48), index);
        }
        assert!(frames.windows(2).all(|w| w[1].pts_ns > w[0].pts_ns));
    }

    #[test]
    fn test_empty_size_is_refused() {
        let interval = FrameInterval::new(Duration::from_millis(10));
        assert!(TestPattern::start(0, 48, interval, |_| {}).is_err());
    }
}
