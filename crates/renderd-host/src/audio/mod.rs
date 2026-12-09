//! The host's audio: capturing what this computer plays and sending it to
//! the viewer.
//!
//! An [`AudioSource`] captures the default output as 48 kHz stereo 16-bit
//! samples, the format `SessionConfig.audio_format` announces. A
//! [`Packetizer`] cuts them into 5 ms audio datagrams, and an
//! [`AudioStream`] runs both for one session: it starts when the session
//! turns audio on and stops when the session ends.
//!
//! Capture never waits on the network. The capture thread hands datagrams
//! to a small queue that a task drains onto the connection; when the queue
//! is full the newest datagram is dropped, and the viewer plays silence for
//! it.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
mod packetizer;
mod stream;

pub use packetizer::Packetizer;
pub use stream::AudioStream;

/// Receives interleaved stereo i16 samples at 48 kHz, any chunk length.
pub type AudioSink = Box<dyn FnMut(&[i16]) + Send + 'static>;

/// A running capture of this computer's audio output.
pub trait AudioSource: Send {
    /// Starts capturing, handing every chunk of samples to `sink` from the
    /// source's own thread.
    ///
    /// # Errors
    /// Returns a description of what failed if capture cannot start.
    fn start(&mut self, sink: AudioSink) -> Result<(), String>;

    /// Stops capturing. `sink` is not called after this returns.
    fn stop(&mut self);
}

/// The audio source for this platform.
///
/// # Errors
/// Returns why audio cannot be captured on this computer.
// Linux always has a source to try; the others can fail here.
#[cfg_attr(target_os = "linux", allow(clippy::unnecessary_wraps))]
pub fn platform_source() -> Result<Box<dyn AudioSource>, String> {
    #[cfg(target_os = "linux")]
    {
        Ok(Box::new(linux::PipeWireSource::new()))
    }
    #[cfg(target_os = "macos")]
    {
        macos::source()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        Err("audio capture is not supported on this platform".into())
    }
}
