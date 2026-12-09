//! Audio capture on Linux: the default output's monitor, through `PipeWire`.
//!
//! The stream asks `PipeWire` for the monitor of the default sink
//! (`stream.capture.sink`), so it hears what this computer plays, in the
//! session's format: S16LE, 48 kHz, stereo. `PipeWire` converts from the
//! sink's own format. Like the screen stream, it runs from a main loop on a
//! thread of its own, stopped through a channel the loop listens on.

use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

use pipewire as pw;
use pw::spa;
use spa::param::audio::{AudioFormat, AudioInfoRaw};
use spa::param::ParamType;
use spa::pod::{Object, Pod, Value};
use spa::utils::SpaTypes;

use super::{AudioSink, AudioSource};
use crate::network::control::{AUDIO_CHANNELS, AUDIO_SAMPLE_RATE};

/// How long to wait for `PipeWire` to take the stream.
const START_TIMEOUT: Duration = Duration::from_secs(5);

/// Bytes in one sample of the stream's format.
const SAMPLE_BYTES: usize = 2;

/// Captures the default output through `PipeWire`.
#[derive(Default)]
pub struct PipeWireSource {
    running: Option<Running>,
}

/// The thread running the capture stream, and the way to stop it.
struct Running {
    quit: pw::channel::Sender<()>,
    thread: JoinHandle<()>,
}

impl PipeWireSource {
    /// A source that has not started.
    pub fn new() -> Self {
        Self::default()
    }
}

impl AudioSource for PipeWireSource {
    fn start(&mut self, sink: AudioSink) -> Result<(), String> {
        self.stop();
        let (quit, quit_rx) = pw::channel::channel();
        let (ready, started) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("renderd-audio".into())
            .spawn(move || {
                if let Err(e) = run(sink, quit_rx, &ready) {
                    let _ = ready.send(Err(e));
                }
            })
            .map_err(|e| format!("could not start the audio thread: {e}"))?;
        self.running = Some(Running { quit, thread });
        let outcome = started
            .recv_timeout(START_TIMEOUT)
            .unwrap_or_else(|_| Err("timed out connecting to PipeWire".into()));
        if outcome.is_err() {
            self.stop();
        }
        outcome
    }

    fn stop(&mut self) {
        if let Some(running) = self.running.take() {
            let _ = running.quit.send(());
            let _ = running.thread.join();
        }
    }
}

impl Drop for PipeWireSource {
    fn drop(&mut self) {
        self.stop();
    }
}

/// What the stream's callbacks work with.
struct Capturing {
    sink: AudioSink,
    samples: Vec<i16>,
}

impl Capturing {
    /// Hands the samples of every queued buffer to the sink.
    fn on_process(&mut self, stream: &pw::stream::Stream) {
        while let Some(mut buffer) = stream.dequeue_buffer() {
            let Some(data) = buffer.datas_mut().first_mut() else {
                continue;
            };
            let offset = data.chunk().offset() as usize;
            let size = data.chunk().size() as usize;
            let Some(bytes) = data.data() else {
                continue;
            };
            let Some(bytes) = bytes.get(offset..offset.saturating_add(size)) else {
                continue;
            };
            self.samples.clear();
            self.samples.extend(
                bytes
                    .chunks_exact(SAMPLE_BYTES)
                    .map(|b| i16::from_le_bytes([b[0], b[1]])),
            );
            if !self.samples.is_empty() {
                (self.sink)(&self.samples);
            }
        }
    }
}

/// The one format the stream accepts, as an `EnumFormat` parameter.
fn format_param() -> Result<Vec<u8>, String> {
    let mut info = AudioInfoRaw::new();
    info.set_format(AudioFormat::S16LE);
    info.set_rate(AUDIO_SAMPLE_RATE);
    info.set_channels(AUDIO_CHANNELS);
    let mut position = [0; spa::sys::SPA_AUDIO_MAX_CHANNELS as usize];
    position[0] = spa::sys::SPA_AUDIO_CHANNEL_FL;
    position[1] = spa::sys::SPA_AUDIO_CHANNEL_FR;
    info.set_position(position);
    let object = Object {
        type_: SpaTypes::ObjectParamFormat.as_raw(),
        id: ParamType::EnumFormat.as_raw(),
        properties: info.into(),
    };
    spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &Value::Object(object),
    )
    .map(|(cursor, _)| cursor.into_inner())
    .map_err(|e| format!("audio format: {e:?}"))
}

/// Body of the audio thread: sets the stream up, reports whether that
/// worked on `ready`, then runs until `quit` says to stop.
fn run(
    sink: AudioSink,
    quit: pw::channel::Receiver<()>,
    ready: &mpsc::Sender<Result<(), String>>,
) -> Result<(), String> {
    let failed = |what: &'static str| move |e: pw::Error| format!("{what}: {e}");
    pw::init();
    let main_loop = pw::main_loop::MainLoopRc::new(None).map_err(failed("main loop"))?;
    let context = pw::context::ContextRc::new(&main_loop, None).map_err(failed("context"))?;
    let core = context
        .connect_rc(None)
        .map_err(failed("connecting to PipeWire"))?;
    let _core_listener = core
        .add_listener_local()
        .error(|id, _seq, res, message| {
            tracing::warn!(id, res, "PipeWire reported an audio error: {message}");
        })
        .register();

    let stream = pw::stream::StreamBox::new(
        &core,
        "renderd-audio",
        pw::properties::properties! {
            *pw::keys::MEDIA_TYPE => "Audio",
            *pw::keys::MEDIA_CATEGORY => "Capture",
            *pw::keys::MEDIA_ROLE => "Music",
            *pw::keys::STREAM_CAPTURE_SINK => "true",
            // Ask for 5 ms quanta, one datagram each, to keep latency low.
            *pw::keys::NODE_LATENCY => "240/48000",
        },
    )
    .map_err(failed("stream"))?;
    let capturing = Capturing {
        sink,
        samples: Vec::new(),
    };
    let _listener = stream
        .add_local_listener_with_user_data(capturing)
        .state_changed(|_, _, old, new| log_state(&old, &new))
        .process(|stream, capturing| capturing.on_process(stream))
        .register()
        .map_err(failed("stream listener"))?;

    let format = format_param()?;
    let mut params: Vec<&Pod> = Pod::from_bytes(&format).into_iter().collect();
    stream
        .connect(
            spa::utils::Direction::Input,
            None,
            pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS,
            &mut params,
        )
        .map_err(failed("connecting the audio stream"))?;

    let main_loop_ref = main_loop.clone();
    let _quit = quit.attach(main_loop.loop_(), move |()| main_loop_ref.quit());
    let _ = ready.send(Ok(()));
    main_loop.run();
    let _ = stream.disconnect();
    Ok(())
}

/// Logs stream state changes, loudly when the stream fails.
fn log_state(old: &pw::stream::StreamState, new: &pw::stream::StreamState) {
    use pw::stream::StreamState;

    match new {
        StreamState::Error(e) => tracing::warn!("Audio capture stream failed: {e}"),
        StreamState::Streaming => tracing::info!("Capturing the default output's audio"),
        _ => tracing::debug!(?old, ?new, "Audio capture stream state changed"),
    }
}
