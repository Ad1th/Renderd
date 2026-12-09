//! The host's audio, played on this computer.
//!
//! Audio datagrams carry 5 ms of interleaved 16-bit PCM each. A
//! [`JitterBuffer`] puts them back in order and holds about 40 ms so late
//! packets still make it. A [`Resampler`] fits the audio to the output
//! device when it does not take the session's rate and channels.

pub mod jitter;
pub mod resample;

pub use jitter::{JitterBuffer, JitterStats, PushOutcome};
pub use resample::Resampler;
