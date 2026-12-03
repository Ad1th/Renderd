//! Memory for captured frames, reused once everyone has let go of a frame.
//!
//! A 1080p frame is 8 MB and the screen produces up to 60 a second. Freshly
//! allocated, each one is a large allocation the allocator maps from the
//! kernel and unmaps again when the frame is dropped, faulting in 2,000 new
//! pages every frame. The pool instead keeps a handle to the last few frames
//! it handed out and refills the memory of one that nobody else holds any
//! more: not the encoder, and not the refiner keeping the newest frame of a
//! still screen.

use std::collections::VecDeque;

use bytes::{Bytes, BytesMut};

/// Frames whose memory the pool keeps for reuse. The encoder and the refiner
/// each hold at most one or two frames, so this is enough to always find a
/// free one without keeping much memory around.
const KEEP: usize = 4;

/// Reusable memory for captured frames.
#[derive(Debug, Default)]
pub struct FramePool {
    /// Frames handed out, oldest first. One that only the pool still holds
    /// can be refilled.
    lent: VecDeque<Bytes>,
}

impl FramePool {
    /// An empty buffer with room for at least `len` bytes, in the memory of an
    /// earlier frame if one is free.
    pub fn take(&mut self, len: usize) -> BytesMut {
        for _ in 0..self.lent.len() {
            let Some(frame) = self.lent.pop_front() else {
                break;
            };
            match frame.try_into_mut() {
                Ok(mut buffer) => {
                    buffer.clear();
                    buffer.reserve(len);
                    return buffer;
                }
                Err(held) => self.lent.push_back(held),
            }
        }
        BytesMut::with_capacity(len)
    }

    /// Turns a filled buffer into a frame's pixels, keeping a handle so its
    /// memory can be reused once the frame is dropped everywhere else.
    pub fn lend(&mut self, buffer: BytesMut) -> Bytes {
        let pixels = buffer.freeze();
        if self.lent.len() >= KEEP {
            // All held elsewhere: let the oldest go back to the allocator
            // when its last holder drops it.
            self.lent.pop_front();
        }
        self.lent.push_back(pixels.clone());
        pixels
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filled(pool: &mut FramePool, len: usize, value: u8) -> Bytes {
        let mut buffer = pool.take(len);
        buffer.resize(len, value);
        pool.lend(buffer)
    }

    #[test]
    fn test_a_dropped_frame_is_reused() {
        let mut pool = FramePool::default();
        let first = filled(&mut pool, 1024, 1);
        let address = first.as_ptr();
        drop(first);
        let buffer = pool.take(1024);
        assert!(buffer.is_empty());
        assert_eq!(buffer.as_ptr(), address, "the memory should come back");
    }

    #[test]
    fn test_a_held_frame_is_left_alone() {
        let mut pool = FramePool::default();
        let held = filled(&mut pool, 1024, 7);
        let second = filled(&mut pool, 1024, 9);
        assert_ne!(held.as_ptr(), second.as_ptr());
        assert!(held.iter().all(|&b| b == 7), "a held frame must not change");
    }

    #[test]
    fn test_a_larger_frame_grows_the_buffer() {
        let mut pool = FramePool::default();
        drop(filled(&mut pool, 16, 0));
        let buffer = pool.take(4096);
        assert!(buffer.capacity() >= 4096);
    }

    #[test]
    fn test_the_pool_keeps_a_bounded_number_of_frames() {
        let mut pool = FramePool::default();
        let held: Vec<_> = (0..10).map(|i| filled(&mut pool, 64, i)).collect();
        assert_eq!(pool.lent.len(), KEEP);
        for (i, frame) in (0_u8..).zip(&held) {
            assert!(frame.iter().all(|&b| b == i));
        }
    }
}
