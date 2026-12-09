//! Jitter buffer: puts received audio packets back in order and plays them
//! out at a steady pace.
//!
//! Packets are keyed by the sequence number of their datagram. The buffer
//! waits until it holds [`JitterBuffer::target_frames`] of audio (about
//! 40 ms) before it starts to play, so packets that arrive late or out of
//! order still have time to land in their slot.
//!
//! - A packet that is still missing when its turn comes plays as silence,
//!   one packet long. If it lands while its slot plays, the rest of the slot
//!   plays from it.
//! - A packet that arrives after its slot played is dropped as late.
//! - When the buffer runs dry it goes back to waiting for the target, and
//!   skips any missing slots before the first packet it then holds, so a
//!   network stall does not add to the latency.
//! - When it holds more than [`JitterBuffer::max_frames`] (about 200 ms) it
//!   drops the oldest packets until it is back at the target.
//! - Sequence numbers wrap at `u32::MAX`. A packet more than
//!   [`RESET_AHEAD`] slots ahead, or more than [`RESET_BEHIND`] slots behind,
//!   of the slot now playing starts the buffer over at that packet.
//!
//! The buffer does no I/O and takes no locks; the playback side wraps it in
//! a mutex.

use std::collections::BTreeMap;

/// Slots ahead of the one playing beyond which a packet restarts the
/// buffer. 64 packets of 5 ms is 320 ms, more than the buffer ever holds.
pub const RESET_AHEAD: u32 = 64;

/// Slots behind the one playing beyond which a packet restarts the buffer
/// rather than counting as late: the host started a new sequence.
pub const RESET_BEHIND: u32 = 1000;

/// Frames per packet assumed for a missing packet before any has arrived:
/// 5 ms at 48 kHz.
const DEFAULT_PACKET_FRAMES: usize = 240;

/// Extended sequence numbers start here, so a packet behind the first one
/// never goes below zero.
const SEQ_BASE: u64 = 1 << 32;

/// What [`JitterBuffer::push`] did with a packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushOutcome {
    /// Stored for playback.
    Stored,
    /// Its slot already played; dropped.
    Late,
    /// The same sequence number is already stored; dropped.
    Duplicate,
    /// Empty, or not a whole number of frames; dropped.
    Invalid,
    /// Too far from the slot playing: the buffer started over at it.
    Reset,
}

/// Counters for logs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct JitterStats {
    /// Packets stored.
    pub stored: u64,
    /// Slots played as silence because their packet never came.
    pub missing: u64,
    /// Packets that came after their slot played.
    pub late: u64,
    /// Packets received twice.
    pub duplicate: u64,
    /// Packets dropped because the buffer was over its maximum.
    pub overflow: u64,
    /// Times the buffer ran dry while playing.
    pub underruns: u64,
    /// Times a sequence jump started the buffer over.
    pub resets: u64,
}

/// Received audio packets in sequence order. See the module docs.
#[derive(Debug)]
pub struct JitterBuffer {
    channels: usize,
    target_frames: usize,
    max_frames: usize,
    /// Extended sequence number of the slot playing now; `None` until the
    /// first packet.
    head: Option<u64>,
    /// Frames of the head slot already played.
    cursor: usize,
    /// Stored packets by extended sequence number, interleaved samples.
    packets: BTreeMap<u64, Vec<i16>>,
    /// Frames stored and not yet played.
    buffered: usize,
    /// Playing, or waiting to reach the target.
    playing: bool,
    /// Length of the last packet stored, used for a missing packet's slot.
    packet_frames: usize,
    stats: JitterStats,
}

impl JitterBuffer {
    /// A buffer for `channels` interleaved channels that starts playing at
    /// `target_frames` buffered and drops old packets above `max_frames`.
    ///
    /// # Panics
    /// If `channels` is zero.
    #[must_use]
    pub fn new(channels: usize, target_frames: usize, max_frames: usize) -> Self {
        assert!(channels > 0, "a jitter buffer needs at least one channel");
        Self {
            channels,
            target_frames,
            max_frames: max_frames.max(target_frames),
            head: None,
            cursor: 0,
            packets: BTreeMap::new(),
            buffered: 0,
            playing: false,
            packet_frames: DEFAULT_PACKET_FRAMES,
            stats: JitterStats::default(),
        }
    }

    /// A buffer for `sample_rate` Hz with `target_ms` and `max_ms` of audio.
    #[must_use]
    pub fn with_millis(channels: usize, sample_rate: u32, target_ms: u32, max_ms: u32) -> Self {
        let frames = |ms: u32| (u64::from(sample_rate) * u64::from(ms) / 1000) as usize;
        Self::new(channels, frames(target_ms), frames(max_ms))
    }

    /// Frames buffered before playback starts.
    #[must_use]
    pub const fn target_frames(&self) -> usize {
        self.target_frames
    }

    /// Frames above which the oldest packets are dropped.
    #[must_use]
    pub const fn max_frames(&self) -> usize {
        self.max_frames
    }

    /// Frames stored and not yet played.
    #[must_use]
    pub const fn buffered_frames(&self) -> usize {
        self.buffered
    }

    /// Whether the buffer is playing, rather than waiting to fill.
    #[must_use]
    pub const fn is_playing(&self) -> bool {
        self.playing
    }

    /// Counters since the buffer was made.
    #[must_use]
    pub const fn stats(&self) -> JitterStats {
        self.stats
    }

    /// Stores the packet with sequence number `seq`; `samples` are
    /// interleaved, a whole number of frames.
    pub fn push(&mut self, seq: u32, samples: Vec<i16>) -> PushOutcome {
        if samples.is_empty() || samples.len() % self.channels != 0 {
            return PushOutcome::Invalid;
        }
        let frames = samples.len() / self.channels;
        let Some(head) = self.head else {
            self.restart_at(seq);
            self.store(SEQ_BASE + u64::from(seq), samples, frames);
            return PushOutcome::Stored;
        };
        // Low 32 bits of `head` are the sequence number playing now.
        #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
        let diff = seq.wrapping_sub(head as u32) as i32;
        if (diff > 0 && diff.unsigned_abs() > RESET_AHEAD)
            || (diff < 0 && diff.unsigned_abs() > RESET_BEHIND)
        {
            self.stats.resets += 1;
            self.restart_at(seq);
            self.store(SEQ_BASE + u64::from(seq), samples, frames);
            return PushOutcome::Reset;
        }
        let Some(ext) = head.checked_add_signed(i64::from(diff)) else {
            return PushOutcome::Invalid;
        };
        if ext < head || (ext == head && self.cursor >= frames) {
            self.stats.late += 1;
            return PushOutcome::Late;
        }
        if self.packets.contains_key(&ext) {
            self.stats.duplicate += 1;
            return PushOutcome::Duplicate;
        }
        self.store(ext, samples, frames);
        self.trim_overflow();
        PushOutcome::Stored
    }

    /// Fills `out` with the next interleaved samples: audio where packets
    /// are, silence for missing packets and while the buffer fills.
    pub fn pull(&mut self, out: &mut [i16]) {
        let ch = self.channels;
        let mut pos = 0;
        while pos + ch <= out.len() {
            if !self.playing && !self.try_start() {
                break;
            }
            let Some(head) = self.head else { break };
            if self.packets.is_empty() {
                // Dry: wait for the target again.
                self.playing = false;
                self.stats.underruns += 1;
                continue;
            }
            let want = (out.len() - pos) / ch;
            if let Some(packet) = self.packets.get(&head) {
                let frames = packet.len() / ch;
                let n = want.min(frames - self.cursor);
                out[pos..pos + n * ch]
                    .copy_from_slice(&packet[self.cursor * ch..(self.cursor + n) * ch]);
                pos += n * ch;
                self.cursor += n;
                self.buffered -= n;
                if self.cursor == frames {
                    self.packets.remove(&head);
                    self.advance();
                }
            } else {
                // Missing: play its slot as silence.
                let n = want.min(self.packet_frames.saturating_sub(self.cursor));
                out[pos..pos + n * ch].fill(0);
                pos += n * ch;
                self.cursor += n;
                if self.cursor >= self.packet_frames {
                    self.stats.missing += 1;
                    self.advance();
                }
            }
        }
        out[pos..].fill(0);
    }

    /// Starts playing if the target is reached, skipping missing slots
    /// before the first stored packet.
    fn try_start(&mut self) -> bool {
        if self.buffered < self.target_frames || self.buffered == 0 {
            return false;
        }
        if let (Some(head), Some(&first)) = (self.head, self.packets.keys().next()) {
            if first > head {
                self.stats.missing += first - head;
                self.head = Some(first);
                self.cursor = 0;
            }
        }
        self.playing = true;
        true
    }

    fn advance(&mut self) {
        if let Some(head) = self.head.as_mut() {
            *head += 1;
        }
        self.cursor = 0;
    }

    fn restart_at(&mut self, seq: u32) {
        self.packets.clear();
        self.head = Some(SEQ_BASE + u64::from(seq));
        self.cursor = 0;
        self.buffered = 0;
        self.playing = false;
    }

    fn store(&mut self, ext: u64, samples: Vec<i16>, frames: usize) {
        let played = if Some(ext) == self.head {
            self.cursor
        } else {
            0
        };
        self.buffered += frames - played;
        self.packet_frames = frames;
        self.packets.insert(ext, samples);
        self.stats.stored += 1;
    }

    /// Above the maximum, drops the oldest packets until back at the target.
    fn trim_overflow(&mut self) {
        if self.buffered <= self.max_frames {
            return;
        }
        while self.buffered > self.target_frames {
            let Some((ext, packet)) = self.packets.pop_first() else {
                break;
            };
            let played = if Some(ext) == self.head {
                self.cursor
            } else {
                0
            };
            self.buffered -= packet.len() / self.channels - played;
            self.stats.overflow += 1;
            self.head = Some(ext + 1);
            self.cursor = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stereo packet of `frames` frames, every sample `value`.
    fn packet(frames: usize, value: i16) -> Vec<i16> {
        vec![value; frames * 2]
    }

    /// Pulls `frames` stereo frames and returns the first sample of each
    /// frame.
    fn play(buffer: &mut JitterBuffer, frames: usize) -> Vec<i16> {
        let mut out = vec![-1; frames * 2];
        buffer.pull(&mut out);
        out.chunks(2).map(|f| f[0]).collect()
    }

    /// Buffer of 2 frames per packet, target 4 frames, max 8.
    fn small() -> JitterBuffer {
        JitterBuffer::new(2, 4, 8)
    }

    #[test]
    fn test_waits_for_target_then_plays_in_order() {
        let mut b = small();
        assert_eq!(b.push(10, packet(2, 1)), PushOutcome::Stored);
        assert_eq!(play(&mut b, 2), vec![0, 0], "silence while filling");
        assert!(!b.is_playing());
        assert_eq!(b.push(12, packet(2, 3)), PushOutcome::Stored);
        assert_eq!(b.push(11, packet(2, 2)), PushOutcome::Stored);
        assert_eq!(play(&mut b, 6), vec![1, 1, 2, 2, 3, 3]);
    }

    #[test]
    fn test_partial_pulls_keep_their_place() {
        let mut b = small();
        b.push(0, packet(2, 1));
        b.push(1, packet(2, 2));
        assert_eq!(play(&mut b, 1), vec![1]);
        assert_eq!(play(&mut b, 2), vec![1, 2]);
        assert_eq!(b.buffered_frames(), 1);
    }

    #[test]
    fn test_missing_packet_plays_as_silence() {
        let mut b = small();
        b.push(0, packet(2, 1));
        b.push(2, packet(2, 3));
        b.push(3, packet(2, 4));
        assert_eq!(play(&mut b, 8), vec![1, 1, 0, 0, 3, 3, 4, 4]);
        assert_eq!(b.stats().missing, 1);
    }

    #[test]
    fn test_packet_after_its_slot_is_late() {
        let mut b = small();
        b.push(0, packet(2, 1));
        b.push(2, packet(2, 3));
        b.push(3, packet(2, 4));
        play(&mut b, 4);
        assert_eq!(b.push(1, packet(2, 2)), PushOutcome::Late);
        assert_eq!(b.push(0, packet(2, 1)), PushOutcome::Late);
        assert_eq!(b.stats().late, 2);
        assert_eq!(play(&mut b, 2), vec![3, 3]);
    }

    #[test]
    fn test_duplicate_is_dropped() {
        let mut b = small();
        b.push(5, packet(2, 1));
        assert_eq!(b.push(6, packet(2, 2)), PushOutcome::Stored);
        assert_eq!(b.push(6, packet(2, 9)), PushOutcome::Duplicate);
        assert_eq!(play(&mut b, 4), vec![1, 1, 2, 2]);
    }

    #[test]
    fn test_overflow_drops_oldest_down_to_target() {
        let mut b = small();
        for seq in 0..5 {
            b.push(seq, packet(2, i16::try_from(seq).unwrap()));
        }
        // 10 frames > max 8: drop oldest until at target 4.
        assert_eq!(b.buffered_frames(), 4);
        assert_eq!(b.stats().overflow, 3);
        assert_eq!(play(&mut b, 4), vec![3, 3, 4, 4]);
    }

    #[test]
    fn test_sequence_wraps() {
        let mut b = small();
        b.push(u32::MAX - 1, packet(2, 1));
        b.push(u32::MAX, packet(2, 2));
        b.push(0, packet(2, 3));
        b.push(1, packet(2, 4));
        assert_eq!(play(&mut b, 8), vec![1, 1, 2, 2, 3, 3, 4, 4]);
        assert_eq!(b.stats().resets, 0);
        // A late packet from before the wrap is still late after it.
        assert_eq!(b.push(u32::MAX, packet(2, 2)), PushOutcome::Late);
    }

    #[test]
    fn test_large_jump_restarts() {
        let mut b = small();
        b.push(100, packet(2, 1));
        b.push(101, packet(2, 2));
        play(&mut b, 2);
        // Slot 101 plays now; one past the reach ahead restarts.
        let far = 101 + RESET_AHEAD + 1;
        assert_eq!(b.push(far, packet(2, 7)), PushOutcome::Reset);
        assert!(!b.is_playing());
        assert_eq!(b.buffered_frames(), 2);
        b.push(far + 1, packet(2, 8));
        assert_eq!(play(&mut b, 4), vec![7, 7, 8, 8]);
        // A new sequence far behind restarts too.
        assert_eq!(
            b.push((far + 2).wrapping_sub(RESET_BEHIND + 1), packet(2, 9)),
            PushOutcome::Reset
        );
        assert_eq!(b.stats().resets, 2);
    }

    #[test]
    fn test_underrun_refills_and_skips_the_stall() {
        let mut b = small();
        b.push(0, packet(2, 1));
        b.push(1, packet(2, 2));
        assert_eq!(play(&mut b, 6), vec![1, 1, 2, 2, 0, 0]);
        assert!(!b.is_playing());
        assert_eq!(b.stats().underruns, 1);
        // Slots 2..5 never come; playback resumes at 5 with no silence for them.
        b.push(5, packet(2, 5));
        assert_eq!(play(&mut b, 2), vec![0, 0], "still filling");
        b.push(6, packet(2, 6));
        assert_eq!(play(&mut b, 4), vec![5, 5, 6, 6]);
        assert_eq!(b.stats().missing, 3);
    }

    #[test]
    fn test_packet_landing_during_its_silent_slot_plays_the_rest() {
        let mut b = small();
        b.push(0, packet(2, 1));
        b.push(2, packet(2, 3));
        b.push(3, packet(2, 4));
        assert_eq!(play(&mut b, 3), vec![1, 1, 0]);
        assert_eq!(b.push(1, packet(2, 2)), PushOutcome::Stored);
        assert_eq!(play(&mut b, 3), vec![2, 3, 3]);
    }

    #[test]
    fn test_invalid_packets_are_refused() {
        let mut b = small();
        assert_eq!(b.push(0, Vec::new()), PushOutcome::Invalid);
        assert_eq!(b.push(0, vec![1, 2, 3]), PushOutcome::Invalid);
        assert_eq!(b.buffered_frames(), 0);
    }

    #[test]
    fn test_with_millis_sizes() {
        let b = JitterBuffer::with_millis(2, 48_000, 40, 200);
        assert_eq!(b.target_frames(), 1920);
        assert_eq!(b.max_frames(), 9600);
    }
}
