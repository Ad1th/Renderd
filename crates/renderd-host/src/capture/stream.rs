//! Receiving the screen from a `PipeWire` stream.
//!
//! The screencast portal hands over a `PipeWire` remote and the node to read.
//! This module says what the host can take (the stream's parameters), reads
//! what the compositor chose, and runs the stream on a thread of its own.

use std::os::fd::OwnedFd;
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

use pipewire as pw;
use pw::spa;
use spa::buffer::meta::{MetaHeader, MetaHeaderFlags, MetaVideoCrop};
use spa::buffer::{ChunkFlags, DataType};
use spa::param::format::{FormatProperties, MediaSubtype, MediaType};
use spa::param::video::VideoInfoRaw;
use spa::param::ParamType;
use spa::pod::{ChoiceValue, Object, Pod, Property, Value};
use spa::utils::{Choice, ChoiceEnum, ChoiceFlags, Fraction, Id, Rectangle, SpaTypes};

use super::convert::{copy_rect, raw_format, row_stride, visible_rect, Layout, OFFERED_FORMATS};
use super::pacing::monotonic_ns;
use super::pool::FramePool;
use crate::error::HostError;
use crate::frame::{RawFormat, RawFrame};

/// Largest picture the host asks for: the most any compositor allocates.
const MAX_SIZE: Rectangle = Rectangle {
    width: 16_384,
    height: 16_384,
};

/// What the host wants from the stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamRequest {
    /// The `PipeWire` node the portal granted.
    pub node_id: u32,
    /// The size the viewer shows the picture at.
    pub width: u32,
    /// See `width`.
    pub height: u32,
    /// The session's frame rate: the compositor need not draw faster.
    pub fps: u32,
    /// Whether the node is a virtual monitor, whose size the host chooses.
    pub virtual_monitor: bool,
}

/// The formats the host accepts, as `EnumFormat` parameters, best first.
///
/// A monitor has the size it has, so any size is accepted, and the viewer's
/// size is only a hint. A virtual monitor takes its size from the stream, so
/// for one the viewer's exact size comes first; it is the same idea
/// gnome-remote-desktop uses to size its virtual monitors. Should the
/// compositor not offer that size, the second parameter still accepts any.
///
/// No `DMA-BUF` modifiers are offered, so the compositor shares system
/// memory that the host can copy from directly.
pub fn format_params(request: &StreamRequest) -> Vec<Object> {
    let wanted = Rectangle {
        width: request.width.max(1),
        height: request.height.max(1),
    };
    let any_size = Value::Choice(ChoiceValue::Rectangle(Choice(
        ChoiceFlags::empty(),
        ChoiceEnum::Range {
            default: wanted,
            min: Rectangle {
                width: 1,
                height: 1,
            },
            max: MAX_SIZE,
        },
    )));
    let mut params = Vec::with_capacity(2);
    if request.virtual_monitor {
        params.push(enum_format(Value::Rectangle(wanted), request.fps));
    }
    params.push(enum_format(any_size, request.fps));
    params
}

/// One `EnumFormat` parameter: raw video in an offered format, at `size`,
/// at a variable rate up to `fps`.
fn enum_format(size: Value, fps: u32) -> Object {
    let fps = fps.max(1);
    let formats = OFFERED_FORMATS.map(|format| Id(format.as_raw()));
    Object {
        type_: SpaTypes::ObjectParamFormat.as_raw(),
        id: ParamType::EnumFormat.as_raw(),
        properties: vec![
            Property::new(
                FormatProperties::MediaType.as_raw(),
                Value::Id(Id(MediaType::Video.as_raw())),
            ),
            Property::new(
                FormatProperties::MediaSubtype.as_raw(),
                Value::Id(Id(MediaSubtype::Raw.as_raw())),
            ),
            Property::new(
                FormatProperties::VideoFormat.as_raw(),
                Value::Choice(ChoiceValue::Id(Choice(
                    ChoiceFlags::empty(),
                    ChoiceEnum::Enum {
                        default: formats[0],
                        alternatives: formats.to_vec(),
                    },
                ))),
            ),
            Property::new(FormatProperties::VideoSize.as_raw(), size),
            // Zero means frames come when the screen changes, not on a clock.
            Property::new(
                FormatProperties::VideoFramerate.as_raw(),
                Value::Fraction(Fraction { num: 0, denom: 1 }),
            ),
            Property::new(
                FormatProperties::VideoMaxFramerate.as_raw(),
                Value::Choice(ChoiceValue::Fraction(Choice(
                    ChoiceFlags::empty(),
                    ChoiceEnum::Range {
                        default: Fraction { num: fps, denom: 1 },
                        min: Fraction { num: 1, denom: 1 },
                        max: Fraction { num: fps, denom: 1 },
                    },
                ))),
            ),
        ],
    }
}

/// The buffer parameters the host sets once the format is agreed: memory it
/// can read (a shared file or plain memory, not `DMA-BUF`), with a header for
/// flags and a crop region for compositors that share part of a buffer.
pub fn buffer_params() -> Vec<Object> {
    let readable = (1 << spa::sys::SPA_DATA_MemFd) | (1 << spa::sys::SPA_DATA_MemPtr);
    vec![
        Object {
            type_: SpaTypes::ObjectParamBuffers.as_raw(),
            id: ParamType::Buffers.as_raw(),
            properties: vec![Property::new(
                spa::sys::SPA_PARAM_BUFFERS_dataType,
                Value::Int(readable),
            )],
        },
        meta_param(
            spa::sys::SPA_META_Header,
            std::mem::size_of::<spa::sys::spa_meta_header>(),
        ),
        meta_param(
            spa::sys::SPA_META_VideoCrop,
            std::mem::size_of::<spa::sys::spa_meta_region>(),
        ),
    ]
}

/// Asks for metadata of `kind`, `size` bytes, on every buffer.
fn meta_param(kind: u32, size: usize) -> Object {
    Object {
        type_: SpaTypes::ObjectParamMeta.as_raw(),
        id: ParamType::Meta.as_raw(),
        properties: vec![
            Property::new(spa::sys::SPA_PARAM_META_type, Value::Id(Id(kind))),
            Property::new(
                spa::sys::SPA_PARAM_META_size,
                Value::Int(i32::try_from(size).unwrap_or(i32::MAX)),
            ),
        ],
    }
}

/// `param` as the bytes of a `PipeWire` pod.
pub fn serialize(param: Object) -> Vec<u8> {
    spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &Value::Object(param),
    )
    .map(|(cursor, _)| cursor.into_inner())
    .unwrap_or_default()
}

/// The format the compositor and the host agreed on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Agreed {
    /// Pixel layout of every buffer.
    pub format: RawFormat,
    /// Width of the buffers in pixels, before any crop.
    pub width: u32,
    /// Height of the buffers in pixels, before any crop.
    pub height: u32,
}

/// Reads the `Format` parameter the stream settled on.
///
/// # Errors
///
/// Returns a description of the problem if it is not raw video in a format
/// the host offered, or has no size.
pub fn agree(param: &Pod) -> Result<Agreed, String> {
    let (media_type, media_subtype) = spa::param::format_utils::parse_format(param)
        .map_err(|e| format!("unreadable stream format: {e}"))?;
    if media_type != MediaType::Video || media_subtype != MediaSubtype::Raw {
        return Err(format!(
            "the stream is {media_type:?}/{media_subtype:?}, not raw video"
        ));
    }
    let mut info = VideoInfoRaw::new();
    info.parse(param)
        .map_err(|e| format!("unreadable video format: {e}"))?;
    let format = raw_format(info.format()).ok_or_else(|| {
        format!(
            "the compositor chose {:?}, which the host did not offer",
            info.format()
        )
    })?;
    let size = info.size();
    if size.width == 0 || size.height == 0 {
        return Err(format!(
            "the stream has no picture: {}x{}",
            size.width, size.height
        ));
    }
    Ok(Agreed {
        format,
        width: size.width,
        height: size.height,
    })
}

/// Buffers that could not be read between two warnings in the log.
const WARN_EVERY: u64 = 300;

/// What the stream's callbacks keep between calls, on the stream's thread.
struct Receiving<F> {
    /// Where each frame goes.
    deliver: F,
    pool: FramePool,
    agreed: Option<Agreed>,
    /// Size of the last frame delivered, to log when it changes.
    last_size: Option<(u32, u32)>,
    unreadable: u64,
}

impl<F: FnMut(&RawFrame)> Receiving<F> {
    fn new(deliver: F) -> Self {
        Self {
            deliver,
            pool: FramePool::default(),
            agreed: None,
            last_size: None,
            unreadable: 0,
        }
    }

    /// The stream settled a parameter: on its format, remember it and say
    /// which buffers the host wants.
    fn on_param(&mut self, stream: &pw::stream::Stream, id: u32, param: Option<&Pod>) {
        if id != ParamType::Format.as_raw() {
            return;
        }
        self.agreed = None;
        let Some(param) = param else {
            return;
        };
        match agree(param) {
            Ok(agreed) => {
                tracing::info!(
                    format = ?agreed.format,
                    width = agreed.width,
                    height = agreed.height,
                    "Screencast stream format agreed"
                );
                self.agreed = Some(agreed);
                let params: Vec<_> = buffer_params().into_iter().map(serialize).collect();
                let mut pods: Vec<&Pod> =
                    params.iter().filter_map(|p| Pod::from_bytes(p)).collect();
                if let Err(e) = stream.update_params(&mut pods) {
                    tracing::warn!("could not set the screencast buffer parameters: {e}");
                }
            }
            Err(e) => tracing::error!("Screencast stream unusable: {e}"),
        }
    }

    /// A buffer is ready: copy out the newest picture and deliver it.
    fn on_process(&mut self, stream: &pw::stream::Stream) {
        // Only the newest picture matters; older ones go straight back.
        let mut newest = None;
        while let Some(buffer) = stream.dequeue_buffer() {
            newest = Some(buffer);
        }
        let (Some(mut buffer), Some(agreed)) = (newest, self.agreed) else {
            return;
        };
        let frame = match self.copy_out(&mut buffer, agreed) {
            Ok(Some(frame)) => frame,
            Ok(None) => return,
            Err(e) => {
                self.unreadable += 1;
                if self.unreadable % WARN_EVERY == 1 {
                    tracing::warn!(count = self.unreadable, "Unreadable screencast buffer: {e}");
                }
                return;
            }
        };
        // The compositor gets its buffer back before the encoder runs.
        drop(buffer);

        let size = (frame.width, frame.height);
        if self.last_size != Some(size) {
            tracing::info!(
                width = frame.width,
                height = frame.height,
                format = ?frame.format,
                previous = ?self.last_size,
                "Capturing the screen at this size"
            );
            self.last_size = Some(size);
        }
        (self.deliver)(&frame);
    }

    /// Copies the picture out of `buffer`, or `None` if it holds no new one.
    fn copy_out(
        &mut self,
        buffer: &mut pw::buffer::Buffer<'_>,
        agreed: Agreed,
    ) -> Result<Option<RawFrame>, String> {
        if buffer
            .find_meta::<MetaHeader>()
            .is_some_and(|header| header.flags().contains(MetaHeaderFlags::CORRUPTED))
        {
            return Ok(None);
        }
        let crop = buffer
            .find_meta::<MetaVideoCrop>()
            .map(MetaVideoCrop::meta_region)
            .filter(|region| region.is_valid())
            .map(|region| {
                let (at, size) = (region.position(), region.size());
                (at.x, at.y, size.width, size.height)
            });
        let Some(data) = buffer.datas_mut().first_mut() else {
            return Ok(None);
        };
        let kind = data.type_();
        if kind != DataType::MemFd && kind != DataType::MemPtr {
            return Err(format!("{kind:?} memory cannot be read"));
        }
        let chunk = data.chunk();
        // An empty chunk carries no picture: a cursor-only update, or a
        // frame the compositor dropped.
        if chunk.size() == 0 || chunk.flags().contains(ChunkFlags::CORRUPTED) {
            return Ok(None);
        }
        let (offset, chunk_stride) = (chunk.offset(), chunk.stride());
        let stride = row_stride(chunk_stride, agreed.width, 4)
            .ok_or_else(|| format!("unusable stride {chunk_stride}"))?;
        let Some(pixels) = data.data() else {
            return Err("the buffer is not mapped".into());
        };
        // The chunk offset counts from the start of the memory, modulo its size.
        let layout = Layout {
            offset: offset as usize % pixels.len().max(1),
            stride,
            bytes_per_pixel: 4,
        };
        let rect = visible_rect(agreed.width, agreed.height, crop);
        let mut out = self
            .pool
            .take(rect.width as usize * 4 * rect.height as usize);
        copy_rect(pixels, layout, rect, &mut out)?;
        Ok(Some(RawFrame {
            width: rect.width,
            height: rect.height,
            stride: rect.width * 4,
            format: agreed.format,
            data: self.pool.lend(out),
            pts_ns: monotonic_ns(),
        }))
    }
}

/// Longest the stream thread may take to connect to the remote.
const START_TIMEOUT: Duration = Duration::from_secs(5);

/// A thread receiving a screencast stream and delivering its frames.
///
/// `PipeWire` runs the stream from a loop that owns its thread, so the
/// stream lives on a thread of its own, and is stopped through a channel
/// the loop listens on.
pub struct StreamThread {
    quit: pw::channel::Sender<()>,
    thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for StreamThread {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StreamThread")
            .field("running", &self.thread.is_some())
            .finish_non_exhaustive()
    }
}

impl StreamThread {
    /// Connects to the `PipeWire` `remote` the portal opened and reads
    /// `request.node_id` from it, handing each new picture to `deliver`.
    ///
    /// # Errors
    ///
    /// Returns [`HostError::Initialization`] if the thread cannot start or
    /// the stream cannot be set up.
    pub fn start(
        remote: OwnedFd,
        request: StreamRequest,
        deliver: impl FnMut(&RawFrame) + Send + 'static,
    ) -> Result<Self, HostError> {
        let (quit, quit_rx) = pw::channel::channel();
        let (ready, started) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("renderd-pipewire".into())
            .spawn(move || {
                if let Err(e) = run(remote, &request, deliver, quit_rx, &ready) {
                    let _ = ready.send(Err(e));
                }
            })
            .map_err(|e| {
                HostError::Initialization(format!("could not start the PipeWire thread: {e}"))
            })?;
        let mut stream = Self {
            quit,
            thread: Some(thread),
        };
        let outcome = started
            .recv_timeout(START_TIMEOUT)
            .unwrap_or_else(|_| Err("timed out connecting to PipeWire".into()));
        match outcome {
            Ok(()) => Ok(stream),
            Err(e) => {
                stream.stop();
                Err(HostError::Initialization(format!(
                    "screencast stream failed: {e}"
                )))
            }
        }
    }

    /// Stops the stream and waits for its thread; no frame is delivered
    /// after this returns.
    pub fn stop(&mut self) {
        let _ = self.quit.send(());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for StreamThread {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Body of the stream thread: sets the stream up, reports whether that
/// worked on `ready`, then runs until `quit` says to stop.
fn run<F: FnMut(&RawFrame) + 'static>(
    remote: OwnedFd,
    request: &StreamRequest,
    deliver: F,
    quit: pw::channel::Receiver<()>,
    ready: &mpsc::Sender<Result<(), String>>,
) -> Result<(), String> {
    let failed = |what: &'static str| move |e: pw::Error| format!("{what}: {e}");
    pw::init();
    let main_loop = pw::main_loop::MainLoopRc::new(None).map_err(failed("main loop"))?;
    let context = pw::context::ContextRc::new(&main_loop, None).map_err(failed("context"))?;
    let core = context
        .connect_fd_rc(remote, None)
        .map_err(failed("connecting to the portal's remote"))?;
    let _core_listener = core
        .add_listener_local()
        .error(|id, _seq, res, message| {
            tracing::warn!(id, res, "PipeWire reported an error: {message}");
        })
        .register();

    let stream = pw::stream::StreamBox::new(
        &core,
        "renderd-capture",
        pw::properties::properties! {
            *pw::keys::MEDIA_TYPE => "Video",
            *pw::keys::MEDIA_CATEGORY => "Capture",
            *pw::keys::MEDIA_ROLE => "Screen",
        },
    )
    .map_err(failed("stream"))?;
    let _listener = stream
        .add_local_listener_with_user_data(Receiving::new(deliver))
        .state_changed(|_, _, old, new| log_state(&old, &new))
        .param_changed(|stream, receiving, id, param| receiving.on_param(stream, id, param))
        .process(|stream, receiving| receiving.on_process(stream))
        .register()
        .map_err(failed("stream listener"))?;

    let formats: Vec<_> = format_params(request).into_iter().map(serialize).collect();
    let mut pods: Vec<&Pod> = formats.iter().filter_map(|p| Pod::from_bytes(p)).collect();
    stream
        .connect(
            spa::utils::Direction::Input,
            Some(request.node_id),
            pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS,
            &mut pods,
        )
        .map_err(failed("connecting the stream"))?;

    let main_loop_ref = main_loop.clone();
    let _quit = quit.attach(main_loop.loop_(), move |()| main_loop_ref.quit());
    let _ = ready.send(Ok(()));
    main_loop.run();
    let _ = stream.disconnect();
    Ok(())
}

/// Logs stream state changes, loudly when the stream fails or ends.
fn log_state(old: &pw::stream::StreamState, new: &pw::stream::StreamState) {
    use pw::stream::StreamState;

    match new {
        StreamState::Error(e) => tracing::error!("Screencast stream failed: {e}"),
        StreamState::Unconnected if matches!(old, StreamState::Streaming) => {
            tracing::warn!("Screencast stream ended; the desktop may have stopped sharing");
        }
        _ => tracing::debug!(?old, ?new, "Screencast stream state changed"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spa::param::video::VideoFormat;
    use spa::pod::deserialize::PodDeserializer;

    fn request(virtual_monitor: bool) -> StreamRequest {
        StreamRequest {
            node_id: 42,
            width: 1920,
            height: 1080,
            fps: 60,
            virtual_monitor,
        }
    }

    /// Serializes and parses back, as `PipeWire` would read it.
    fn round_trip(param: Object) -> Object {
        let bytes = serialize(param);
        match PodDeserializer::deserialize_any_from(&bytes).unwrap().1 {
            Value::Object(object) => object,
            other => panic!("not an object: {other:?}"),
        }
    }

    fn property(object: &Object, key: u32) -> &Value {
        &object
            .properties
            .iter()
            .find(|p| p.key == key)
            .unwrap_or_else(|| panic!("no property {key}"))
            .value
    }

    #[test]
    fn test_formats_offered_are_raw_video_in_four_byte_layouts() {
        let format = round_trip(format_params(&request(false)).remove(0));
        assert_eq!(format.id, ParamType::EnumFormat.as_raw());
        assert_eq!(
            property(&format, FormatProperties::MediaSubtype.as_raw()),
            &Value::Id(Id(MediaSubtype::Raw.as_raw()))
        );
        let Value::Choice(ChoiceValue::Id(Choice(
            _,
            ChoiceEnum::Enum {
                default,
                alternatives,
            },
        ))) = property(&format, FormatProperties::VideoFormat.as_raw())
        else {
            panic!("formats are not an enum");
        };
        assert_eq!(*default, Id(VideoFormat::BGRx.as_raw()));
        let offered: Vec<_> = OFFERED_FORMATS.iter().map(|f| Id(f.as_raw())).collect();
        assert_eq!(alternatives, &offered);
        // No modifier property: shared memory, not DMA-BUF.
        assert!(format
            .properties
            .iter()
            .all(|p| p.key != FormatProperties::VideoModifier.as_raw()));
    }

    #[test]
    fn test_monitor_accepts_any_size_with_the_viewers_as_a_hint() {
        let params = format_params(&request(false));
        assert_eq!(params.len(), 1);
        let format = round_trip(params.into_iter().next().unwrap());
        let Value::Choice(ChoiceValue::Rectangle(Choice(_, ChoiceEnum::Range { default, .. }))) =
            property(&format, FormatProperties::VideoSize.as_raw())
        else {
            panic!("size is not a range");
        };
        assert_eq!((default.width, default.height), (1920, 1080));
    }

    #[test]
    fn test_virtual_monitor_asks_for_the_viewers_size_first() {
        let params = format_params(&request(true));
        assert_eq!(params.len(), 2);
        let first = round_trip(params.into_iter().next().unwrap());
        let Value::Rectangle(size) = property(&first, FormatProperties::VideoSize.as_raw()) else {
            panic!("size is not fixed");
        };
        assert_eq!((size.width, size.height), (1920, 1080));
    }

    #[test]
    fn test_frame_rate_is_capped_at_the_session_rate() {
        let format = round_trip(format_params(&request(false)).remove(0));
        let Value::Choice(ChoiceValue::Fraction(Choice(_, ChoiceEnum::Range { max, .. }))) =
            property(&format, FormatProperties::VideoMaxFramerate.as_raw())
        else {
            panic!("max frame rate is not a range");
        };
        assert_eq!((max.num, max.denom), (60, 1));
    }

    /// A `Format` parameter as a compositor would settle it.
    fn settled(format: VideoFormat, width: u32, height: u32) -> Vec<u8> {
        serialize(Object {
            type_: SpaTypes::ObjectParamFormat.as_raw(),
            id: ParamType::Format.as_raw(),
            properties: vec![
                Property::new(
                    FormatProperties::MediaType.as_raw(),
                    Value::Id(Id(MediaType::Video.as_raw())),
                ),
                Property::new(
                    FormatProperties::MediaSubtype.as_raw(),
                    Value::Id(Id(MediaSubtype::Raw.as_raw())),
                ),
                Property::new(
                    FormatProperties::VideoFormat.as_raw(),
                    Value::Id(Id(format.as_raw())),
                ),
                Property::new(
                    FormatProperties::VideoSize.as_raw(),
                    Value::Rectangle(Rectangle { width, height }),
                ),
                Property::new(
                    FormatProperties::VideoFramerate.as_raw(),
                    Value::Fraction(Fraction { num: 0, denom: 1 }),
                ),
            ],
        })
    }

    fn agree_bytes(bytes: &[u8]) -> Result<Agreed, String> {
        agree(Pod::from_bytes(bytes).unwrap())
    }

    #[test]
    fn test_settled_format_is_read_back() {
        assert_eq!(
            agree_bytes(&settled(VideoFormat::BGRA, 2560, 1440)),
            Ok(Agreed {
                format: RawFormat::Bgra,
                width: 2560,
                height: 1440,
            })
        );
        assert_eq!(
            agree_bytes(&settled(VideoFormat::RGBx, 800, 600)).map(|a| a.format),
            Ok(RawFormat::Rgbx)
        );
    }

    #[test]
    fn test_formats_the_host_did_not_offer_are_refused() {
        assert!(agree_bytes(&settled(VideoFormat::NV12, 1920, 1080)).is_err());
        assert!(agree_bytes(&settled(VideoFormat::BGRx, 0, 1080)).is_err());
    }

    #[test]
    fn test_buffers_are_shared_memory_with_header_and_crop() {
        let params: Vec<_> = buffer_params().into_iter().map(round_trip).collect();
        let Value::Int(types) = property(&params[0], spa::sys::SPA_PARAM_BUFFERS_dataType) else {
            panic!("data type is not an int");
        };
        assert_eq!(*types, 0b110, "MemPtr and MemFd");
        let metas: Vec<_> = params[1..]
            .iter()
            .map(|p| property(p, spa::sys::SPA_PARAM_META_type).clone())
            .collect();
        assert_eq!(
            metas,
            [
                Value::Id(Id(spa::sys::SPA_META_Header)),
                Value::Id(Id(spa::sys::SPA_META_VideoCrop))
            ]
        );
    }
}
