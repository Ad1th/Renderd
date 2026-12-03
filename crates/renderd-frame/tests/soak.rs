//! Long-haul soak of the viewer's receive path (#135).
//!
//! One hour at 60 fps is 216,000 frames. This test pushes that many frames,
//! fragmented as the host sends them, through `ReceiveWindow` on a link that
//! drops fragments now and then, and answers its retransmit requests the way
//! the host does. Time is simulated, so the hour takes a few seconds.
//!
//! A counting allocator tracks the bytes held on the heap. After a warm-up
//! the held bytes must stay flat (within 5 %), and the window must never hold
//! more than a handful of frames: a leak of one small allocation per frame
//! would show up as hundreds of kilobytes here.
//!
//! `RENDERD_SOAK_FRAMES` overrides the frame count, for a longer run.
//!
//! This file holds one test on purpose: the allocator counts the whole test
//! binary, so a second test running in parallel would blur the numbers.

use std::alloc::{GlobalAlloc, Layout, System};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use bytes::Bytes;
use renderd_frame::{
    FragmentHeader, ReceiveOutput, ReceiveWindow, FLAG_FIRST_FRAG, FLAG_KEYFRAME, FLAG_LAST_FRAG,
};

struct Counting;

static LIVE_BYTES: AtomicUsize = AtomicUsize::new(0);

// SAFETY: forwards every call to the system allocator unchanged; only counts.
#[allow(unsafe_code)]
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = System.alloc(layout);
        if !ptr.is_null() {
            LIVE_BYTES.fetch_add(layout.size(), Ordering::Relaxed);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        System.dealloc(ptr, layout);
        LIVE_BYTES.fetch_sub(layout.size(), Ordering::Relaxed);
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let new = System.realloc(ptr, layout, new_size);
        if !new.is_null() {
            LIVE_BYTES.fetch_add(new_size, Ordering::Relaxed);
            LIVE_BYTES.fetch_sub(layout.size(), Ordering::Relaxed);
        }
        new
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

const FRAME_INTERVAL: Duration = Duration::from_micros(16_667);
const ONE_WAY: Duration = Duration::from_millis(2);
const STEP: Duration = Duration::from_millis(1);
const FRAGMENT_BYTES: usize = 1_200;
/// One fragment in 500 is lost on the way, first send or resend.
const LOSS_ONE_IN: u64 = 500;

/// Deterministic xorshift, so a failing run replays exactly.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

fn fragment(frame_id: u64, frag_id: u16, frag_total: u16, key: bool) -> (FragmentHeader, Bytes) {
    let mut flags = 0;
    if frag_id == 0 {
        flags |= FLAG_FIRST_FRAG;
    }
    if frag_id + 1 == frag_total {
        flags |= FLAG_LAST_FRAG;
    }
    if key {
        flags |= FLAG_KEYFRAME;
    }
    let header = FragmentHeader {
        frame_id,
        frag_id,
        frag_total,
        flags,
        pts_offset_us: 0,
    };
    (header, Bytes::from(vec![0u8; FRAGMENT_BYTES]))
}

// A test knob, not app configuration: figment would be overkill here.
#[allow(clippy::disallowed_methods)]
fn frame_count() -> u64 {
    std::env::var("RENDERD_SOAK_FRAMES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(216_000)
}

#[test]
#[allow(clippy::too_many_lines)]
fn test_one_hour_of_frames_keeps_memory_flat() {
    let frames = frame_count();
    let warm_up = frames / 10;
    let mut rng = Rng(0x5eed_cafe);
    let start = Instant::now();
    let mut window = ReceiveWindow::default();
    window.set_rtt(ONE_WAY * 2);
    let mut out = ReceiveOutput::default();

    let mut wire: VecDeque<(Instant, FragmentHeader, Bytes)> = VecDeque::new();
    // What the host still remembers, for resends: (frame_id, frag_total, key).
    // The host keeps a short history only, like its retransmit cache.
    let mut history: VecDeque<(u64, u16, bool)> = VecDeque::new();
    let mut requests: VecDeque<(Instant, u64, Vec<u16>)> = VecDeque::new();
    let mut force_keyframe = false;

    let mut delivered = 0u64;
    let mut max_held = 0usize;
    let mut baseline: Option<usize> = None;
    let mut low = usize::MAX;
    let mut high = 0usize;
    let mut samples = 0u32;
    let mut next_sample = warm_up;

    let mut now = start;
    let mut next_capture = start;
    let mut frame_id = 1u64;
    let end_of_capture = start + FRAME_INTERVAL * u32::try_from(frames).unwrap();

    while frame_id <= frames || now < end_of_capture + Duration::from_secs(1) {
        if frame_id <= frames && now >= next_capture {
            let key = frame_id == 1 || frame_id % 120 == 0 || std::mem::take(&mut force_keyframe);
            let total: u16 = if key {
                40
            } else {
                2 + u16::try_from(rng.next() % 6).unwrap()
            };
            history.push_back((frame_id, total, key));
            if history.len() > 64 {
                history.pop_front();
            }
            for i in 0..total {
                if rng.next() % LOSS_ONE_IN != 0 {
                    let (h, p) = fragment(frame_id, i, total, key);
                    wire.push_back((now + ONE_WAY, h, p));
                }
            }
            frame_id += 1;
            next_capture += FRAME_INTERVAL;
        }

        while requests.front().is_some_and(|(t, _, _)| *t <= now) {
            let (_, id, frag_ids) = requests.pop_front().unwrap();
            let Some(&(_, total, key)) = history.iter().find(|(f, _, _)| *f == id) else {
                continue;
            };
            let ids: Vec<u16> = if frag_ids.is_empty() {
                (0..total).collect()
            } else {
                frag_ids
            };
            for i in ids {
                if rng.next() % LOSS_ONE_IN != 0 {
                    let (h, p) = fragment(id, i, total, key);
                    wire.push_back((now + ONE_WAY, h, p));
                }
            }
        }

        while wire.front().is_some_and(|(t, _, _)| *t <= now) {
            let (_, h, p) = wire.pop_front().unwrap();
            window.insert(h, p, now, &mut out).unwrap();
        }
        window.poll(now, &mut out);

        delivered += out.frames.len() as u64;
        for nack in out.nacks.drain(..) {
            requests.push_back((now + ONE_WAY, nack.frame_id, nack.frag_ids));
        }
        if out.need_keyframe {
            force_keyframe = true;
        }
        out.clear();
        max_held = max_held.max(window.held_frames());

        // Sample the heap about once a simulated second after the warm-up,
        // at a quiet moment: nothing in flight and nothing held. Fragments
        // on the wire are the test's own, not the window's.
        if frame_id >= next_sample
            && wire.is_empty()
            && requests.is_empty()
            && window.held_frames() == 0
        {
            let live = LIVE_BYTES.load(Ordering::Relaxed);
            baseline.get_or_insert(live);
            low = low.min(live);
            high = high.max(live);
            samples += 1;
            next_sample = frame_id + 60;
        }

        now += STEP;
    }

    let baseline = baseline.expect("no samples taken");
    assert!(samples >= 100, "only {samples} heap samples");
    let end = LIVE_BYTES.load(Ordering::Relaxed);
    #[allow(clippy::cast_precision_loss)]
    let spread = (high - low) as f64 / baseline as f64;
    println!(
        "{frames} frames: {delivered} delivered, {} lost, {} recovered, \
         at most {max_held} held; heap {low}..{high} bytes (baseline {baseline}, end {end}), \
         spread {:.1}%",
        window.lost_frames(),
        window.recovered_frames(),
        spread * 100.0
    );

    assert!(
        delivered >= frames * 99 / 100,
        "only {delivered} of {frames} frames reached the decoder"
    );
    assert!(max_held <= 16, "window held up to {max_held} frames");
    assert!(
        spread < 0.05,
        "held heap moved {:.1}% ({low}..{high} bytes) after the warm-up",
        spread * 100.0
    );
}
