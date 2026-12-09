//! Plays an [`AudioFeed`] on the default output device through `cpal`.
//!
//! The stream asks for the session's rate (48 kHz) in stereo, as 32-bit
//! float if the device offers it, then 16-bit, 32-bit or unsigned 16-bit
//! integer samples. A device that offers none of those at 48 kHz runs at
//! its own default configuration, and the [`Resampler`] fits the audio to
//! it.
//!
//! The `cpal` stream lives on its own thread, because on some platforms it
//! cannot move between threads. Its callback holds the jitter buffer's lock
//! only to copy out the samples it needs; resampling and conversion happen
//! after the lock is let go.
//!
//! With no output device (a headless machine, CI) playback warns once per
//! process and the session goes on without sound.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};

use super::{AudioFeed, Resampler, StreamFormat};

/// How long [`AudioPlayback::start`] waits for the device to open.
const OPEN_TIMEOUT: Duration = Duration::from_secs(3);

/// Set once "no audio device" has been logged in this process.
static WARNED_NO_DEVICE: AtomicBool = AtomicBool::new(false);

/// Logs why audio cannot play: a warning the first time, debug after.
fn warn_once(reason: &str) {
    if WARNED_NO_DEVICE.swap(true, Ordering::Relaxed) {
        tracing::debug!("Host audio not played: {reason}");
    } else {
        tracing::warn!("Host audio is on but cannot be played; going on without sound: {reason}");
    }
}

/// Sound playing from an [`AudioFeed`]. Stops when dropped.
#[derive(Debug)]
pub struct AudioPlayback {
    stop: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl AudioPlayback {
    /// Opens the default output device and starts playing `feed`.
    ///
    /// Returns `None`, after a warning, if there is no device or it cannot
    /// be opened. Blocks while the device opens, up to a few seconds.
    #[must_use]
    pub fn start(format: StreamFormat, feed: AudioFeed) -> Option<Self> {
        let (ready_tx, ready_rx) = mpsc::channel::<Result<String, String>>();
        let (stop_tx, stop_rx) = mpsc::channel::<()>();
        let thread = std::thread::Builder::new()
            .name("renderd-audio-out".into())
            .spawn(move || match open(format, feed) {
                Ok((stream, description)) => {
                    let _ = ready_tx.send(Ok(description));
                    // Play until the handle is dropped.
                    let _ = stop_rx.recv();
                    drop(stream);
                }
                Err(e) => {
                    let _ = ready_tx.send(Err(e));
                }
            });
        let thread = match thread {
            Ok(thread) => thread,
            Err(e) => {
                warn_once(&format!("audio thread did not start: {e}"));
                return None;
            }
        };
        match ready_rx.recv_timeout(OPEN_TIMEOUT) {
            Ok(Ok(description)) => {
                tracing::info!("Playing the host's audio on {description}");
                Some(Self {
                    stop: Some(stop_tx),
                    thread: Some(thread),
                })
            }
            Ok(Err(e)) => {
                warn_once(&e);
                let _ = thread.join();
                None
            }
            Err(_) => {
                // Still opening; dropping `stop_tx` closes it once it does.
                warn_once("the output device did not open in time");
                None
            }
        }
    }
}

impl Drop for AudioPlayback {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Opens the default output device and starts a stream that plays `feed`.
/// Returns the stream and a description for the log.
fn open(format: StreamFormat, feed: AudioFeed) -> Result<(cpal::Stream, String), String> {
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .ok_or_else(|| "no output device".to_string())?;
    let config = choose_config(&device, format.sample_rate)?;
    let name = device
        .description()
        .map_or_else(|_| "the default output device".into(), |d| d.to_string());
    let description = format!(
        "{name} ({} Hz, {} channels, {})",
        config.sample_rate(),
        config.channels(),
        config.sample_format()
    );
    let sample_format = config.sample_format();
    let config: cpal::StreamConfig = config.into();
    let stream = match sample_format {
        SampleFormat::F32 => build::<f32>(&device, config, format, feed),
        SampleFormat::I16 => build::<i16>(&device, config, format, feed),
        SampleFormat::I32 => build::<i32>(&device, config, format, feed),
        SampleFormat::U16 => build::<u16>(&device, config, format, feed),
        SampleFormat::F64 => build::<f64>(&device, config, format, feed),
        other => return Err(format!("the output device wants {other} samples")),
    }?;
    stream
        .play()
        .map_err(|e| format!("the output stream did not start: {e}"))?;
    Ok((stream, description))
}

/// Preference among sample formats; `None` for ones this does not write.
const fn format_rank(format: SampleFormat) -> Option<u8> {
    match format {
        SampleFormat::F32 => Some(0),
        SampleFormat::I16 => Some(1),
        SampleFormat::I32 => Some(2),
        SampleFormat::U16 => Some(3),
        SampleFormat::F64 => Some(4),
        _ => None,
    }
}

/// Stereo at `rate` in the best sample format, else the device default.
fn choose_config(device: &cpal::Device, rate: u32) -> Result<cpal::SupportedStreamConfig, String> {
    let preferred = device.supported_output_configs().ok().and_then(|configs| {
        configs
            .filter(|c| c.channels() == 2)
            .filter_map(|c| Some((format_rank(c.sample_format())?, c)))
            .filter_map(|(rank, c)| Some((rank, c.try_with_sample_rate(rate)?)))
            .min_by_key(|(rank, _)| *rank)
            .map(|(_, c)| c)
    });
    preferred.map_or_else(
        || {
            device
                .default_output_config()
                .map_err(|e| format!("the output device has no usable configuration: {e}"))
        },
        Ok,
    )
}

/// Builds the output stream for sample type `T`.
fn build<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    format: StreamFormat,
    feed: AudioFeed,
) -> Result<cpal::Stream, String>
where
    T: SizedSample + FromSample<f32>,
{
    let out_channels = usize::from(config.channels);
    let in_channels = usize::from(format.channels);
    let mut resampler = Resampler::new(
        format.sample_rate,
        in_channels,
        config.sample_rate,
        out_channels,
    );
    let mut input: Vec<i16> = Vec::with_capacity(8192);
    let mut mixed: Vec<f32> = Vec::with_capacity(8192);
    let mut stream_errors = 0_u64;
    device
        .build_output_stream::<T, _, _>(
            config,
            move |data: &mut [T], _| {
                let frames = data.len() / out_channels;
                input.resize(resampler.input_needed(frames) * in_channels, 0);
                feed.pull(&mut input);
                resampler.push(&input);
                mixed.resize(frames * out_channels, 0.0);
                resampler.render(&mut mixed);
                for (out, &sample) in data.iter_mut().zip(&mixed) {
                    *out = T::from_sample(sample);
                }
            },
            move |e| {
                stream_errors += 1;
                if stream_errors == 1 {
                    tracing::warn!("Audio output error: {e}");
                } else {
                    tracing::debug!("Audio output error: {e}");
                }
            },
            None,
        )
        .map_err(|e| format!("the output stream did not open: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_format_preference() {
        assert!(format_rank(SampleFormat::F32) < format_rank(SampleFormat::I16));
        assert!(format_rank(SampleFormat::I16) < format_rank(SampleFormat::U16));
        assert_eq!(format_rank(SampleFormat::U8), None);
    }

    /// Without a device (CI) this warns and returns `None`; with one it
    /// plays silence. Either way it must not panic.
    #[test]
    fn test_start_never_panics() {
        let feed = AudioFeed::new(StreamFormat::DEFAULT);
        let playback = AudioPlayback::start(StreamFormat::DEFAULT, feed);
        drop(playback);
    }
}
