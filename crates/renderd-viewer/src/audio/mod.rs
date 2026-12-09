//! The host's audio, played on this computer.
//!
//! Audio datagrams carry 5 ms of interleaved 16-bit PCM each. A
//! [`JitterBuffer`] puts them back in order and holds about 40 ms so late
//! packets still make it.

pub mod jitter;

pub use jitter::{JitterBuffer, JitterStats, PushOutcome};
