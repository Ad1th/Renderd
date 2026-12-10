//! Audio capture on macOS: what this computer plays, through `ScreenCaptureKit`.
//! Screen Recording permission is required. Without it, `start()` fails and the
//! session continues without sound.

use renderd_sc_sys::{AudioStream, ContentFilter, ScreenRecordingPermission};

use super::{AudioSink, AudioSource};
use crate::network::control::{AUDIO_CHANNELS, AUDIO_SAMPLE_RATE};

/// Captures system audio through `ScreenCaptureKit`.
#[derive(Default)]
struct ScreenCaptureAudioSource {
    stream: Option<AudioStream>,
}

impl AudioSource for ScreenCaptureAudioSource {
    fn start(&mut self, sink: AudioSink) -> Result<(), String> {
        self.stop();
        if !ScreenRecordingPermission::check().is_granted() {
            return Err("Screen Recording permission is required for macOS audio capture".into());
        }
        let filter = ContentFilter::main_display().map_err(|e| e.to_string())?;
        let stream = AudioStream::new(&filter, AUDIO_SAMPLE_RATE, AUDIO_CHANNELS, sink)
            .map_err(|e| e.to_string())?;
        stream.start().map_err(|e| e.to_string())?;
        self.stream = Some(stream);
        Ok(())
    }

    fn stop(&mut self) {
        if let Some(stream) = self.stream.take() {
            if let Err(error) = stream.stop() {
                tracing::warn!(%error, "Failed to stop macOS audio capture");
            }
        }
    }
}

impl Drop for ScreenCaptureAudioSource {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The macOS audio source.
///
/// # Errors
/// This function never fails. `start()` reports capture failures.
#[allow(clippy::unnecessary_wraps)]
pub fn source() -> Result<Box<dyn AudioSource>, String> {
    Ok(Box::new(ScreenCaptureAudioSource::default()))
}
