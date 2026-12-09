//! One session's audio: capture, packetize, send.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use bytes::Bytes;
use tokio::sync::mpsc;

use super::{AudioSink, AudioSource, Packetizer};

/// Datagrams waiting for the send task: 32 is 160 ms of audio. The queue only
/// fills if the runtime stalls; then new audio is dropped rather than late.
const QUEUE_DATAGRAMS: usize = 32;

/// Microseconds since this process first asked, on a monotonic clock.
fn monotonic_us() -> u64 {
    static ORIGIN: OnceLock<Instant> = OnceLock::new();
    let origin = *ORIGIN.get_or_init(Instant::now);
    u64::try_from(origin.elapsed().as_micros()).unwrap_or(u64::MAX)
}

/// The sink a source hands its samples to: packetizes them and queues the
/// datagrams without ever waiting. Counts what the full queue dropped.
fn queueing_sink(queue: mpsc::Sender<Bytes>, dropped: Arc<AtomicU64>) -> AudioSink {
    let mut packetizer = Packetizer::new();
    Box::new(move |samples| {
        packetizer.push(samples, monotonic_us(), |datagram| {
            if queue.try_send(Bytes::from(datagram)).is_err() {
                dropped.fetch_add(1, Ordering::Relaxed);
            }
        });
    })
}

/// The audio of one session. Capture stops when this is dropped.
pub struct AudioStream {
    source: Box<dyn AudioSource>,
}

impl std::fmt::Debug for AudioStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AudioStream").finish_non_exhaustive()
    }
}

impl AudioStream {
    /// Starts sending this computer's audio on `conn`, if `enabled` (the
    /// session's `audio_enabled`).
    ///
    /// Returns `None` when audio is off, or when it cannot be captured; the
    /// session goes on without it. Starting capture can block briefly.
    /// Must be called inside a Tokio runtime.
    pub fn start(enabled: bool, conn: &quinn::Connection) -> Option<Self> {
        let conn = conn.clone();
        Self::start_with(enabled, super::platform_source, move |datagram| {
            // A datagram the connection cannot take (closed, too small a
            // path) is dropped like a lost one.
            conn.send_datagram(datagram).is_ok()
        })
    }

    /// [`Self::start`] with the source and the send step given.
    ///
    /// `deliver` sends one datagram and returns whether it was taken.
    pub fn start_with(
        enabled: bool,
        source: impl FnOnce() -> Result<Box<dyn AudioSource>, String>,
        deliver: impl Fn(Bytes) -> bool + Send + 'static,
    ) -> Option<Self> {
        if !enabled {
            return None;
        }
        let mut source = match source() {
            Ok(source) => source,
            Err(e) => {
                tracing::warn!("Audio is on for this session but cannot be captured: {e}");
                return None;
            }
        };
        let (queue, mut queued) = mpsc::channel::<Bytes>(QUEUE_DATAGRAMS);
        let dropped = Arc::new(AtomicU64::new(0));
        let sink = queueing_sink(queue, Arc::clone(&dropped));
        let sender = tokio::spawn(async move {
            let mut sent = 0_u64;
            let mut refused = 0_u64;
            while let Some(datagram) = queued.recv().await {
                if deliver(datagram) {
                    sent += 1;
                } else {
                    refused += 1;
                }
            }
            tracing::debug!(
                sent,
                refused,
                queue_full = dropped.load(Ordering::Relaxed),
                "Audio stream ended"
            );
        });
        if let Err(e) = source.start(sink) {
            tracing::warn!("Audio is on for this session but capture did not start: {e}");
            sender.abort();
            return None;
        }
        tracing::info!("Streaming this computer's audio to the viewer (48 kHz stereo PCM)");
        Some(Self { source })
    }
}

impl Drop for AudioStream {
    fn drop(&mut self) {
        // Stopping the source drops its sink and with it the queue, which
        // ends the send task once it has sent what is left.
        self.source.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// A source that hands one chunk of samples over when it starts.
    struct FakeSource {
        samples: Vec<i16>,
        fail: bool,
        sink: Option<AudioSink>,
        stopped: Arc<Mutex<bool>>,
    }

    impl AudioSource for FakeSource {
        fn start(&mut self, mut sink: AudioSink) -> Result<(), String> {
            if self.fail {
                return Err("no device".into());
            }
            sink(&self.samples);
            self.sink = Some(sink);
            Ok(())
        }

        fn stop(&mut self) {
            self.sink = None;
            *self.stopped.lock().unwrap() = true;
        }
    }

    fn fake(samples: usize, fail: bool) -> (Box<dyn AudioSource>, Arc<Mutex<bool>>) {
        let stopped = Arc::new(Mutex::new(false));
        let source = FakeSource {
            samples: vec![0; samples],
            fail,
            sink: None,
            stopped: Arc::clone(&stopped),
        };
        (Box::new(source), stopped)
    }

    fn recorder() -> (Arc<Mutex<Vec<Bytes>>>, impl Fn(Bytes) -> bool + Send) {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&sent);
        (sent, move |d| {
            sink.lock().unwrap().push(d);
            true
        })
    }

    #[tokio::test]
    async fn test_audio_off_never_opens_a_source() {
        let (_, deliver) = recorder();
        let stream = AudioStream::start_with(
            false,
            || panic!("the source must not be opened when audio is off"),
            deliver,
        );
        assert!(stream.is_none());
    }

    #[tokio::test]
    async fn test_failed_capture_leaves_the_session_without_audio() {
        let (_, deliver) = recorder();
        let no_source = AudioStream::start_with(true, || Err("no PipeWire".into()), deliver);
        assert!(no_source.is_none());
        let (sent, deliver) = recorder();
        let (source, _) = fake(super::super::packetizer::PACKET_SAMPLES, true);
        assert!(AudioStream::start_with(true, || Ok(source), deliver).is_none());
        assert_eq!(sent.lock().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn test_samples_reach_the_connection_and_stop_ends_capture() {
        let (sent, deliver) = recorder();
        let (source, stopped) = fake(super::super::packetizer::PACKET_SAMPLES * 3, false);
        let stream = AudioStream::start_with(true, || Ok(source), deliver).unwrap();
        for _ in 0..100 {
            if sent.lock().unwrap().len() == 3 {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert_eq!(sent.lock().unwrap().len(), 3);
        drop(stream);
        assert!(*stopped.lock().unwrap());
    }

    #[test]
    fn test_a_full_queue_drops_instead_of_blocking() {
        let (queue, _queued) = mpsc::channel(2);
        let dropped = Arc::new(AtomicU64::new(0));
        let mut sink = queueing_sink(queue, Arc::clone(&dropped));
        // Five packets into a queue of two, with nobody draining it.
        sink(&[0; super::super::packetizer::PACKET_SAMPLES * 5]);
        assert_eq!(dropped.load(Ordering::Relaxed), 3);
    }
}
