//! Low-latency H.264 and HEVC encoding of captured pictures.

use std::collections::VecDeque;
use std::ffi::{CStr, CString};
use std::ptr;
use std::sync::OnceLock;

use ff::AVPixelFormat;
use ffmpeg_sys_next as ff;

use crate::annexb;
use crate::error::check;
#[cfg(target_os = "linux")]
use crate::hw::VaapiFrames;
#[cfg(target_os = "windows")]
use crate::mf;
#[cfg(target_os = "windows")]
use crate::nv12::Plane;
use crate::raw::{CodecContext, Frame, Packet};
use crate::scale::{alloc_frame, Scaler};
#[cfg(target_os = "linux")]
use crate::VaapiDevice;
use crate::{Codec, Error, Input, InputFormat};

/// VA-API is Linux's; elsewhere no value of this type is ever made (see
/// `vaapi_upload`), so an encoder never has an upload step.
#[cfg(not(target_os = "linux"))]
struct VaapiFrames;

#[cfg(not(target_os = "linux"))]
impl VaapiFrames {
    #[allow(clippy::unused_self)]
    fn new_ref(&self) -> Result<*mut ff::AVBufferRef, Error> {
        Err(Error::Missing("VA-API".to_string()))
    }

    #[allow(clippy::unused_self)]
    fn upload(&self, _src: &Frame, _dst: &mut Frame) -> Result<(), Error> {
        Err(Error::Missing("VA-API".to_string()))
    }
}

/// Opens the VA-API surface pool a `_vaapi` encoder uploads to.
#[cfg(target_os = "linux")]
fn vaapi_upload(width: i32, height: i32) -> Result<(VaapiFrames, Frame), Error> {
    let frames = VaapiFrames::new(&VaapiDevice::open()?, width, height)?;
    Ok((frames, Frame::alloc()?))
}

/// There is no VA-API off Linux.
#[cfg(not(target_os = "linux"))]
fn vaapi_upload(_width: i32, _height: i32) -> Result<(VaapiFrames, Frame), Error> {
    Err(Error::Missing("VA-API".to_string()))
}

/// How an encoder is set up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncoderConfig {
    /// The codec to produce.
    pub codec: Codec,
    /// Width of the encoded picture; input of another size is scaled to
    /// fit, and keeps its shape.
    pub width: u32,
    /// Height of the encoded picture.
    pub height: u32,
    /// Frames per second the capture runs at, which rate control budgets
    /// for.
    pub frame_rate: u32,
    /// Target bitrate in kilobits per second.
    pub bitrate_kbps: u32,
}

/// One encoded frame: an Annex-B access unit with start codes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedPacket {
    /// The NAL units.
    pub data: Vec<u8>,
    /// Whether this is a keyframe the decoder can start from.
    pub keyframe: bool,
    /// The timestamp the frame was submitted with.
    pub pts: i64,
}

/// How a new bitrate takes effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BitrateChange {
    /// The encoder follows it from the next frame.
    Live,
    /// The encoder cannot change bitrate mid-stream, so it is re-created at
    /// the new one at the next requested keyframe and keeps the old one
    /// until then.
    AtNextKeyframe,
}

/// Frames submitted but not yet out of the encoder. With no B-frames and no
/// lookahead every encoder used here returns a frame's packet before taking
/// many more, so this is generous.
const MAX_IN_FLIGHT: usize = 32;

/// This crate's name for Windows' own H.264 encoder.
#[cfg(target_os = "windows")]
const WINDOWS_H264: &str = "h264_windows";

/// One picture out of an encoder.
pub struct Output {
    /// The Annex-B access unit.
    pub data: Vec<u8>,
    pub keyframe: bool,
    /// The number the picture was handed in with.
    pub index: i64,
}

/// What turns pictures into packets.
enum Engine {
    Ffmpeg(Ffmpeg),
    /// Windows' own H.264 encoder.
    #[cfg(target_os = "windows")]
    Windows(mf::H264),
}

/// An encoder that FFmpeg has or wraps.
struct Ffmpeg {
    ctx: CodecContext,
    /// For a VA-API encoder: the surface pool and the surface a picture is
    /// copied to before it is encoded.
    upload: Option<(VaapiFrames, Frame)>,
    packet: Packet,
}

/// An open encoder.
pub struct Encoder {
    config: EncoderConfig,
    /// The name of the encoder in use, such as `libx264`: FFmpeg's, where it
    /// is one of FFmpeg's.
    name: &'static str,
    engine: Engine,
    /// The picture in the encoder's input format, rewritten every frame.
    frame: Frame,
    scaler: Scaler,
    /// The encoder's own timestamp for the next frame. Encoders run on a
    /// constant frame rate clock, whatever the capture timestamps do.
    next_pts: i64,
    /// Encoder timestamp and caller timestamp of each frame in flight.
    in_flight: VecDeque<(i64, i64)>,
    /// The parameter-set NAL units of the last keyframe that had them.
    parameter_sets: Vec<Vec<u8>>,
    /// A bitrate waiting for the next keyframe (see [`BitrateChange`]).
    pending_bitrate: Option<u32>,
}

impl std::fmt::Debug for Encoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Encoder")
            .field("name", &self.name)
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl Encoder {
    /// Opens the first encoder for `config.codec` that works on this
    /// machine.
    ///
    /// Software H.264 comes from libopenh264, which the static release
    /// build includes, or from libx264 in a distribution's FFmpeg.
    pub fn new(config: EncoderConfig) -> Result<Self, Error> {
        crate::route_logs_to_tracing();
        let mut tried = Vec::new();
        for &name in candidates(config.codec) {
            match Self::open(name, config) {
                Ok(encoder) => {
                    tracing::info!(encoder = name, codec = %config.codec, "Encoder opened");
                    return Ok(encoder);
                }
                Err(e) => {
                    tracing::debug!(encoder = name, "Encoder unavailable: {e}");
                    tried.push(format!("{name}: {e}"));
                }
            }
        }
        Err(Error::NoEncoder {
            codec: config.codec.name(),
            tried: if tried.is_empty() {
                "none".to_string()
            } else {
                tried.join("; ")
            },
        })
    }

    fn open(name: &'static str, config: EncoderConfig) -> Result<Self, Error> {
        let int = |v: u32| {
            i32::try_from(v).map_err(|_| Error::InvalidInput(format!("{v} is out of range")))
        };
        let (width, height, fps) = (
            int(config.width)?,
            int(config.height)?,
            int(config.frame_rate.max(1))?,
        );
        let format = input_format(name);
        let mut frame = Frame::alloc()?;
        alloc_frame(&mut frame, format, width, height)?;
        Ok(Self {
            config,
            name,
            engine: open_engine(name, config, (width, height, fps), format)?,
            frame,
            scaler: Scaler::new(),
            next_pts: 0,
            in_flight: VecDeque::new(),
            parameter_sets: Vec::new(),
            pending_bitrate: None,
        })
    }

    /// The name of the encoder in use, such as `h264_vaapi`.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        self.name
    }

    /// The settings the encoder runs with. The bitrate is the one in
    /// effect, not one waiting for a keyframe.
    #[must_use]
    pub const fn config(&self) -> &EncoderConfig {
        &self.config
    }

    /// Changes the target bitrate, live where the encoder supports it and
    /// at the next requested keyframe otherwise.
    pub fn set_bitrate(&mut self, kbps: u32) -> BitrateChange {
        if !changes_bitrate_live(self.name) {
            self.pending_bitrate = Some(kbps).filter(|&k| k != self.config.bitrate_kbps);
            return BitrateChange::AtNextKeyframe;
        }
        match &mut self.engine {
            // SAFETY: the context is open and owned here. libx264 and NVENC
            // compare these fields with their own before every frame and
            // reconfigure when they differ.
            Engine::Ffmpeg(engine) => {
                rate_control(kbps).apply(unsafe { &mut *engine.ctx.as_ptr() });
            }
            // Not one that `changes_bitrate_live` names.
            #[cfg(target_os = "windows")]
            Engine::Windows(_) => {}
        }
        self.config.bitrate_kbps = kbps;
        self.pending_bitrate = None;
        BitrateChange::Live
    }

    /// Re-creates the encoder at a bitrate that was waiting for a keyframe,
    /// returning what the old one still held. The old encoder carries on
    /// if a new one cannot be opened.
    fn apply_pending_bitrate(&mut self) -> Result<Vec<EncodedPacket>, Error> {
        let Some(kbps) = self.pending_bitrate.take() else {
            return Ok(Vec::new());
        };
        let config = EncoderConfig {
            bitrate_kbps: kbps,
            ..self.config
        };
        match Self::open(self.name, config) {
            Ok(fresh) => {
                tracing::debug!(
                    encoder = self.name,
                    kbps,
                    "Encoder re-created at a new bitrate"
                );
                std::mem::replace(self, fresh).finish()
            }
            Err(e) => {
                tracing::warn!(encoder = self.name, kbps, "Keeping the old bitrate: {e}");
                Ok(Vec::new())
            }
        }
    }

    /// Encodes one captured picture, scaling it to the encoder's size if it
    /// differs, and returns every packet that came out. `pts` comes back on
    /// this picture's packet. With `keyframe` the picture is encoded as an
    /// IDR, which a decoder can start from.
    pub fn encode(
        &mut self,
        input: &Input<'_>,
        pts: i64,
        keyframe: bool,
    ) -> Result<Vec<EncodedPacket>, Error> {
        let image = input.image()?;
        let mut packets = if keyframe {
            self.apply_pending_bitrate()?
        } else {
            Vec::new()
        };
        // SAFETY: the frame is owned here. The encoder may still hold a
        // reference to the previous picture's buffers; this copies them
        // away first if so.
        check("av_frame_make_writable", unsafe {
            ff::av_frame_make_writable(self.frame.as_ptr())
        })?;
        self.scaler.convert(&image, &mut self.frame)?;
        let encoder_pts = self.next_pts;
        self.next_pts += 1;
        // SAFETY: the frame is owned here and holds the converted picture.
        unsafe {
            let f = &mut *self.frame.as_ptr();
            f.pts = encoder_pts;
            // Encoders turn an I picture type into an IDR (libx264 only with
            // forced-idr set); the key flag says the same to newer FFmpeg.
            if keyframe {
                f.pict_type = ff::AVPictureType::AV_PICTURE_TYPE_I;
                f.flags |= ff::AV_FRAME_FLAG_KEY;
            } else {
                f.pict_type = ff::AVPictureType::AV_PICTURE_TYPE_NONE;
                f.flags &= !ff::AV_FRAME_FLAG_KEY;
            }
        }
        if self.in_flight.len() == MAX_IN_FLIGHT {
            self.in_flight.pop_front();
        }
        self.in_flight.push_back((encoder_pts, pts));

        let mut out = Vec::new();
        match &mut self.engine {
            Engine::Ffmpeg(engine) => engine.encode(&self.frame, &mut out)?,
            #[cfg(target_os = "windows")]
            Engine::Windows(engine) => {
                let (luma, chroma) = nv12_planes(&self.frame)?;
                engine.send(luma, chroma, encoder_pts, keyframe)?;
                while let Some(output) = engine.receive()? {
                    out.push(output);
                }
            }
        }
        packets.extend(self.packets(out));
        Ok(packets)
    }

    /// Ends the stream and returns the packets of any frames still inside
    /// the encoder, so none is lost when the encoder is replaced.
    pub fn finish(mut self) -> Result<Vec<EncodedPacket>, Error> {
        let mut out = Vec::new();
        match &mut self.engine {
            Engine::Ffmpeg(engine) => engine.finish(&mut out)?,
            #[cfg(target_os = "windows")]
            Engine::Windows(engine) => {
                engine.end()?;
                while let Some(output) = engine.receive()? {
                    out.push(output);
                }
            }
        }
        Ok(self.packets(out))
    }

    /// What came out of the encoder, as the caller wants it: with the
    /// timestamp it gave, and keyframes complete.
    fn packets(&mut self, out: Vec<Output>) -> Vec<EncodedPacket> {
        out.into_iter()
            .map(|output| {
                let mut packet = EncodedPacket {
                    data: output.data,
                    keyframe: output.keyframe,
                    pts: self.caller_pts(output.index),
                };
                ensure_parameter_sets(&mut packet, self.config.codec, &mut self.parameter_sets);
                packet
            })
            .collect()
    }

    /// The caller's timestamp for the frame the encoder stamped
    /// `encoder_pts`, forgetting it and any older frame.
    fn caller_pts(&mut self, encoder_pts: i64) -> i64 {
        while let Some(&(ours, theirs)) = self.in_flight.front() {
            self.in_flight.pop_front();
            if ours == encoder_pts {
                return theirs;
            }
        }
        encoder_pts
    }
}

impl Ffmpeg {
    fn open(
        name: &'static str,
        config: EncoderConfig,
        (width, height, fps): (i32, i32, i32),
        format: AVPixelFormat,
    ) -> Result<Self, Error> {
        let c_name = CString::new(name).map_err(|_| Error::Missing(name.to_string()))?;
        // SAFETY: the name is NUL-terminated; the descriptor returned lives
        // for the whole program.
        let codec = unsafe { ff::avcodec_find_encoder_by_name(c_name.as_ptr()) };
        if codec.is_null() {
            return Err(Error::Missing(name.to_string()));
        }
        let upload = if name.ends_with("_vaapi") {
            Some(vaapi_upload(width, height)?)
        } else {
            None
        };
        let mut ctx = CodecContext::alloc(codec)?;
        // SAFETY: the context is freshly allocated and not yet opened, which
        // is when these fields may be set.
        unsafe {
            let c = &mut *ctx.as_ptr();
            c.width = width;
            c.height = height;
            c.pix_fmt = format;
            if let Some((frames, _)) = &upload {
                c.pix_fmt = ff::AVPixelFormat::AV_PIX_FMT_VAAPI;
                c.hw_frames_ctx = frames.new_ref()?;
            }
            c.time_base = ff::AVRational { num: 1, den: fps };
            c.framerate = ff::AVRational { num: fps, den: 1 };
            // No B-frames: each frame goes out as soon as it is encoded.
            c.max_b_frames = 0;
            c.gop_size = gop_size(fps);
            rate_control(config.bitrate_kbps).apply(c);
            // Slice threads only, which encode one frame in parallel; frame
            // threads add a frame of delay per thread.
            c.thread_type = ff::FF_THREAD_SLICE;
            c.thread_count = 0;
            // Tag the stream as what it is, BT.709 limited range, which is
            // what the viewer's renderers assume.
            c.color_primaries = ff::AVColorPrimaries::AVCOL_PRI_BT709;
            c.color_trc = ff::AVColorTransferCharacteristic::AVCOL_TRC_BT709;
            c.colorspace = ff::AVColorSpace::AVCOL_SPC_BT709;
            c.color_range = ff::AVColorRange::AVCOL_RANGE_MPEG;
        }
        let mut opts = Options::new();
        for &(key, value) in options(name) {
            opts.set(key, value);
        }
        ctx.open(codec, &mut opts.0)?;
        opts.warn_unused(name);
        Ok(Self {
            ctx,
            upload,
            packet: Packet::alloc()?,
        })
    }

    /// Encodes `frame`, moving every finished packet into `out`.
    fn encode(&mut self, frame: &Frame, out: &mut Vec<Output>) -> Result<(), Error> {
        let source = match &mut self.upload {
            Some((frames, surface)) => {
                frames.upload(frame, surface)?;
                surface.as_ptr()
            }
            None => frame.as_ptr(),
        };
        let mut ret = self.send(source);
        if ret == ff::AVERROR(ff::EAGAIN) {
            // Output is waiting; take it and offer the frame again.
            self.drain(out)?;
            ret = self.send(source);
        }
        check("avcodec_send_frame", ret)?;
        self.drain(out)
    }

    /// Ends the stream and moves what is left in the encoder into `out`.
    fn finish(&mut self, out: &mut Vec<Output>) -> Result<(), Error> {
        check("avcodec_send_frame", self.send(ptr::null()))?;
        self.drain(out)
    }

    fn send(&self, frame: *const ff::AVFrame) -> i32 {
        // SAFETY: the context is open; `frame` is null or a frame of the
        // encoder's size and input format.
        unsafe { ff::avcodec_send_frame(self.ctx.as_ptr(), frame) }
    }

    /// Moves every finished packet into `out`.
    fn drain(&mut self, out: &mut Vec<Output>) -> Result<(), Error> {
        loop {
            // SAFETY: the context is open and the packet is owned here.
            let ret =
                unsafe { ff::avcodec_receive_packet(self.ctx.as_ptr(), self.packet.as_ptr()) };
            if ret == ff::AVERROR(ff::EAGAIN) || ret == ff::AVERROR_EOF {
                return Ok(());
            }
            check("avcodec_receive_packet", ret)?;
            // SAFETY: avcodec_receive_packet just filled the packet.
            let (index, flags) = unsafe {
                let p = &*self.packet.as_ptr();
                (p.pts, p.flags)
            };
            out.push(Output {
                data: self.packet.data().to_vec(),
                keyframe: flags & ff::AV_PKT_FLAG_KEY != 0,
                index,
            });
            self.packet.unref();
        }
    }
}

/// Opens the encoder called `name`, for pictures in `format`.
fn open_engine(
    name: &'static str,
    config: EncoderConfig,
    size: (i32, i32, i32),
    format: AVPixelFormat,
) -> Result<Engine, Error> {
    #[cfg(target_os = "windows")]
    if name == WINDOWS_H264 {
        return mf::H264::open(&config, rate_control(config.bitrate_kbps), gop_size(size.2))
            .map(Engine::Windows);
    }
    Ffmpeg::open(name, config, size, format).map(Engine::Ffmpeg)
}

/// The NV12 picture in `frame`, as its two planes.
#[cfg(target_os = "windows")]
fn nv12_planes(frame: &Frame) -> Result<(Plane<'_>, Plane<'_>), Error> {
    // SAFETY: the frame is live, and its buffers were allocated for an NV12
    // picture of its own size: full-height luma, half-height chroma.
    unsafe {
        let f = &*frame.as_ptr();
        let plane = |n: usize, rows: i32| {
            let stride = usize::try_from(f.linesize[n]);
            match (stride, usize::try_from(rows)) {
                (Ok(stride), Ok(rows)) if !f.data[n].is_null() => Ok(Plane {
                    data: std::slice::from_raw_parts(f.data[n], stride * rows),
                    stride,
                }),
                _ => Err(Error::InvalidInput("a picture without pixels".to_string())),
            }
        };
        Ok((plane(0, f.height)?, plane(1, (f.height + 1) / 2)?))
    }
}

/// The codecs this machine can encode, in [`Codec::ALL`] order.
///
/// Worked out once per process by encoding a frame of each codec with the
/// encoder [`Encoder::new`] would pick, which also catches a GPU driver
/// that lists a codec but fails to encode it.
pub fn encodable_codecs() -> &'static [Codec] {
    static CODECS: OnceLock<Vec<Codec>> = OnceLock::new();
    CODECS.get_or_init(|| {
        Codec::ALL
            .into_iter()
            .filter(|&codec| match encodes_a_frame(codec) {
                Ok(name) => {
                    tracing::info!(%codec, encoder = name, "Can encode");
                    true
                }
                Err(e) => {
                    tracing::info!(%codec, "Cannot encode: {e}");
                    false
                }
            })
            .collect()
    })
}

/// Encodes one black frame of `codec`, returning the encoder's name if a
/// keyframe came out.
fn encodes_a_frame(codec: Codec) -> Result<&'static str, Error> {
    // Larger than every hardware encoder's minimum size.
    let (width, height) = (320, 192);
    let mut encoder = Encoder::new(EncoderConfig {
        codec,
        width,
        height,
        frame_rate: 30,
        bitrate_kbps: 1_000,
    })?;
    let data = vec![0; width as usize * height as usize * 4];
    let input = Input {
        data: &data,
        width,
        height,
        stride: width as usize * 4,
        format: InputFormat::Bgrx,
    };
    let mut packets = encoder.encode(&input, 0, true)?;
    let name = encoder.name();
    packets.extend(encoder.finish()?);
    if packets.first().is_some_and(|p| p.keyframe) {
        Ok(name)
    } else {
        Err(Error::InvalidInput(format!("{name} produced no keyframe")))
    }
}

/// Whether the encoder called `name` follows a bitrate change mid-stream.
/// libx264 and NVENC reconfigure in place (NVENC where the GPU supports it,
/// keeping the old rate otherwise); FFmpeg's VA-API and OpenH264 wrappers
/// read the bitrate only when opened.
fn changes_bitrate_live(name: &str) -> bool {
    matches!(name, "libx264" | "h264_nvenc" | "hevc_nvenc")
}

/// Pictures from one keyframe to the next that nobody asked for.
///
/// Keyframes come when the viewer asks for one; a periodic one every 20
/// seconds, as on macOS, bounds how long damage can last.
const fn gop_size(fps: i32) -> i32 {
    fps.saturating_mul(20)
}

/// Rate control settings for one target bitrate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateControl {
    /// Average bits per second.
    pub bit_rate: i64,
    /// Highest bits per second over the buffer's span.
    pub max_rate: i64,
    /// Size of the rate control buffer (VBV) in bits.
    pub buffer_size: i32,
}

impl RateControl {
    fn apply(self, c: &mut ff::AVCodecContext) {
        c.bit_rate = self.bit_rate;
        c.rc_max_rate = self.max_rate;
        c.rc_buffer_size = self.buffer_size;
    }
}

/// Rate control for a target of `kbps`.
///
/// Peaks of up to 1.6 times the target are allowed, as on the macOS host,
/// so a keyframe or a burst of motion is not starved. The buffer holds a
/// quarter second at that peak: room for a keyframe several frames' budget
/// in size, while no frame can put more than about 250 ms of link time in
/// front of the frames after it.
fn rate_control(kbps: u32) -> RateControl {
    let bit_rate = i64::from(kbps) * 1000;
    let max_rate = bit_rate * 8 / 5;
    RateControl {
        bit_rate,
        max_rate,
        buffer_size: i32::try_from(max_rate / 4).unwrap_or(i32::MAX),
    }
}

/// Makes sure a keyframe carries the parameter sets a decoder needs to start
/// from it, adding the last ones seen if the encoder left them out.
///
/// The viewer joins and recovers at keyframes, and rebuilds its decoder
/// when the parameter sets change, so every keyframe must have them. The
/// encoders used here repeat them on every IDR when asked to; this catches
/// one that does not.
fn ensure_parameter_sets(packet: &mut EncodedPacket, codec: Codec, last: &mut Vec<Vec<u8>>) {
    if !packet.keyframe {
        return;
    }
    let sets: Vec<Vec<u8>> = annexb::nal_units(&packet.data)
        .into_iter()
        .filter(|nal| annexb::is_parameter_set(nal, codec))
        .map(<[u8]>::to_vec)
        .collect();
    if !sets.is_empty() {
        *last = sets;
    } else if last.is_empty() {
        tracing::warn!(%codec, "Keyframe without parameter sets, and none seen before");
    } else {
        packet.data = annexb::with_parameter_sets(&packet.data, last, codec);
    }
}

/// The encoders to try for `codec`, best first.
///
/// VA-API goes first where it opens, which needs an Intel or AMD GPU with a
/// VA-API driver that encodes the codec, then NVENC, which needs an NVIDIA
/// GPU and driver.
/// Of the software encoders, libopenh264 is BSD licensed and goes in the
/// static LGPL build; libx264 is GPL and only found in a distribution's
/// FFmpeg. No software HEVC encoder is fast enough for live use, so HEVC
/// is only offered with a hardware encoder.
#[cfg(target_os = "linux")]
const fn candidates(codec: Codec) -> &'static [&'static str] {
    match codec {
        Codec::H264 => &["h264_vaapi", "h264_nvenc", "libopenh264", "libx264"],
        Codec::Hevc => &["hevc_vaapi", "hevc_nvenc"],
    }
}

/// Encoders to try on Windows, best first: NVIDIA, AMD, Intel, then Windows'
/// own, which runs on the processor. FFmpeg's wrapper of that one holds
/// pictures back (see [`crate::mf`]) and is only there in case the direct way
/// fails. As on Linux, HEVC is only offered with a hardware encoder.
#[cfg(target_os = "windows")]
const fn candidates(codec: Codec) -> &'static [&'static str] {
    match codec {
        Codec::H264 => &[
            "h264_nvenc",
            "h264_amf",
            "h264_qsv",
            WINDOWS_H264,
            "h264_mf",
        ],
        Codec::Hevc => &["hevc_nvenc", "hevc_amf", "hevc_qsv"],
    }
}

/// The pixel format the encoder called `name` is fed.
fn input_format(name: &str) -> AVPixelFormat {
    if ["_nvenc", "_vaapi", "_amf", "_qsv", "_windows", "_mf"]
        .iter()
        .any(|suffix| name.ends_with(suffix))
    {
        // NVENC takes NV12 natively; it would convert anything else on the
        // GPU with its own idea of the colour matrix. VA-API surfaces are
        // uploaded from NV12. AMF, Quick Sync and Windows' own encoder all
        // take NV12 as their native input too.
        AVPixelFormat::AV_PIX_FMT_NV12
    } else {
        // OpenH264 accepts nothing else.
        AVPixelFormat::AV_PIX_FMT_YUV420P
    }
}

/// Private options for the encoder called `name`, tuned for latency.
fn options(name: &str) -> &'static [(&'static CStr, &'static str)] {
    match name {
        "libx264" => &[
            (c"preset", "veryfast"),
            // No lookahead, no frame threads, no B-frames.
            (c"tune", "zerolatency"),
            // A requested keyframe is an IDR, not just an I-frame that
            // later frames may still reference across.
            (c"forced-idr", "1"),
        ],
        // Rate control on the bitrate rather than a quality target.
        "libopenh264" => &[(c"rc_mode", "bitrate")],
        "h264_vaapi" | "hevc_vaapi" => &[
            // Wait for each frame's packet before taking the next frame,
            // rather than queueing frames on the GPU.
            (c"async_depth", "1"),
        ],
        "h264_nvenc" | "hevc_nvenc" => &[
            // The fastest preset with the ultra-low-latency tuning.
            (c"preset", "p1"),
            (c"tune", "ull"),
            (c"zerolatency", "1"),
            // Hand each frame back as soon as it is encoded.
            (c"delay", "0"),
            (c"rc-lookahead", "0"),
            // Constant bitrate within the small buffer set on the context.
            (c"rc", "cbr"),
            (c"forced-idr", "1"),
            // An unrequested I-frame on a scene cut is a burst the link
            // did not ask for.
            (c"no-scenecut", "1"),
        ],
        "h264_amf" | "hevc_amf" => &[
            // AMD's lowest-latency mode: no lookahead, no B-frames, frames
            // handed back as soon as they are encoded.
            (c"usage", "ultralowlatency"),
            (c"quality", "speed"),
            (c"rc", "cbr"),
            (c"enforce_hrd", "1"),
        ],
        "h264_qsv" | "hevc_qsv" => &[
            (c"preset", "veryfast"),
            (c"async_depth", "1"),
            (c"look_ahead", "0"),
            (c"forced_idr", "1"),
        ],
        "h264_mf" => &[
            // Media Foundation's mode for screen sharing, tuned for text and
            // flat colours.
            (c"scenario", "display_remoting"),
            (c"rate_control", "cbr"),
        ],
        _ => &[],
    }
}

/// An `AVDictionary` of encoder options, freed on drop.
struct Options(*mut ff::AVDictionary);

impl Options {
    const fn new() -> Self {
        Self(ptr::null_mut())
    }

    fn set(&mut self, key: &CStr, value: &str) {
        let Ok(value) = CString::new(value) else {
            return;
        };
        // SAFETY: both strings are NUL-terminated and copied by FFmpeg;
        // `self.0` is null or a dictionary owned here.
        unsafe { ff::av_dict_set(&mut self.0, key.as_ptr(), value.as_ptr(), 0) };
    }

    /// Logs options the encoder did not take, which avcodec_open2 leaves
    /// behind. An older FFmpeg may lack one; the encoder still works.
    fn warn_unused(&self, encoder: &str) {
        let mut entry: *const ff::AVDictionaryEntry = ptr::null();
        loop {
            // SAFETY: `self.0` is null or a dictionary owned here; the empty
            // key with IGNORE_SUFFIX walks every entry after `entry`.
            entry =
                unsafe { ff::av_dict_get(self.0, c"".as_ptr(), entry, ff::AV_DICT_IGNORE_SUFFIX) };
            if entry.is_null() {
                return;
            }
            // SAFETY: a returned entry has NUL-terminated key and value.
            let key = unsafe { CStr::from_ptr((*entry).key) };
            tracing::debug!(encoder, option = %key.to_string_lossy(), "Encoder ignored option");
        }
    }
}

impl Drop for Options {
    fn drop(&mut self) {
        // SAFETY: `self.0` is null or a dictionary owned here.
        unsafe { ff::av_dict_free(&mut self.0) };
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::{Decoder, InputFormat};

    const WIDTH: u32 = 160;
    const HEIGHT: u32 = 96;

    /// A grey BGRx picture with a lighter 32x32 block at `x`.
    fn picture(x: usize) -> Vec<u8> {
        let (w, h) = (WIDTH as usize, HEIGHT as usize);
        let mut data = vec![64; w * h * 4];
        for row in 32..64 {
            data[(row * w + x) * 4..(row * w + x + 32) * 4].fill(200);
        }
        data
    }

    const fn input(data: &[u8]) -> Input<'_> {
        Input {
            data,
            width: WIDTH,
            height: HEIGHT,
            stride: WIDTH as usize * 4,
            format: InputFormat::Bgrx,
        }
    }

    const fn config() -> EncoderConfig {
        EncoderConfig {
            codec: Codec::H264,
            width: WIDTH,
            height: HEIGHT,
            frame_rate: 60,
            bitrate_kbps: 2_000,
        }
    }

    /// A software H.264 encoder, or `None` where FFmpeg has none.
    fn software_encoder() -> Option<Encoder> {
        match Encoder::new(config()) {
            Ok(encoder) => Some(encoder),
            Err(e) => {
                eprintln!("skipping: {e}");
                None
            }
        }
    }

    /// The luma value at (`x`, `y`) of a packed NV12 picture.
    const fn luma(data: &[u8], x: usize, y: usize) -> u8 {
        data[y * WIDTH as usize + x]
    }

    #[test]
    fn a_requested_keyframe_is_an_idr_a_new_decoder_can_start_from() {
        let Some(mut encoder) = software_encoder() else {
            return;
        };
        let mut packets = Vec::new();
        for i in 0..6 {
            let data = picture(16 + 16 * i);
            packets.extend(encoder.encode(&input(&data), 0, i == 3).unwrap());
        }
        let keyframes: Vec<bool> = packets.iter().map(|p| p.keyframe).collect();
        assert_eq!(keyframes, [true, false, false, true, false, false]);
        let is_idr = |nal: &&[u8]| nal[0] & 0x1F == 5;
        assert!(crate::annexb::nal_units(&packets[3].data)
            .iter()
            .any(is_idr));

        assert!(annexb::has_parameter_sets(&packets[3].data, Codec::H264));

        let mut decoder = Decoder::new(Codec::H264).unwrap();
        for packet in &packets[3..] {
            assert_eq!(decoder.decode(&packet.data, 0).unwrap().len(), 1);
        }
    }

    #[test]
    fn libx264_changes_bitrate_live() {
        let Some(mut encoder) = software_encoder() else {
            return;
        };
        if encoder.name() != "libx264" {
            return;
        }
        assert_eq!(encoder.set_bitrate(500), BitrateChange::Live);
        assert_eq!(encoder.config().bitrate_kbps, 500);
        let packets = encoder.encode(&input(&picture(0)), 0, false).unwrap();
        assert!(packets[0].keyframe, "the first frame is always a keyframe");
        let packets = encoder.encode(&input(&picture(16)), 1, false).unwrap();
        assert!(!packets[0].keyframe, "a live change needs no keyframe");
    }

    #[test]
    fn a_deferred_bitrate_recreates_the_encoder_at_the_next_keyframe() {
        let Some(mut encoder) = software_encoder() else {
            return;
        };
        let mut decoder = Decoder::new(Codec::H264).unwrap();
        let mut decode = |packets: Vec<EncodedPacket>| {
            for packet in packets {
                assert_eq!(decoder.decode(&packet.data, packet.pts).unwrap().len(), 1);
            }
        };
        decode(encoder.encode(&input(&picture(0)), 0, false).unwrap());
        // Take the path an encoder without live changes takes.
        encoder.pending_bitrate = Some(800);
        decode(encoder.encode(&input(&picture(16)), 1, false).unwrap());
        assert_eq!(encoder.config().bitrate_kbps, 2_000, "no keyframe yet");

        let packets = encoder.encode(&input(&picture(32)), 2, true).unwrap();
        assert_eq!(encoder.config().bitrate_kbps, 800);
        assert!(packets[0].keyframe);
        assert_eq!(packets[0].pts, 2);
        decode(packets);
        decode(encoder.encode(&input(&picture(48)), 3, false).unwrap());
    }

    #[test]
    fn only_libx264_and_nvenc_change_bitrate_live() {
        assert!(changes_bitrate_live("libx264"));
        assert!(changes_bitrate_live("hevc_nvenc"));
        assert!(!changes_bitrate_live("libopenh264"));
        assert!(!changes_bitrate_live("h264_vaapi"));
    }

    #[test]
    fn finishing_returns_every_frame_still_inside() {
        let Some(mut encoder) = software_encoder() else {
            return;
        };
        let mut pts = Vec::new();
        for i in 0..3_u8 {
            let data = picture(16 * usize::from(i));
            let packets = encoder.encode(&input(&data), i64::from(i), false).unwrap();
            pts.extend(packets.iter().map(|p| p.pts));
        }
        pts.extend(encoder.finish().unwrap().iter().map(|p| p.pts));
        assert_eq!(pts, [0, 1, 2]);
    }

    #[test]
    fn rate_control_allows_short_peaks_in_a_small_buffer() {
        assert_eq!(
            rate_control(6_000),
            RateControl {
                bit_rate: 6_000_000,
                max_rate: 9_600_000,
                buffer_size: 2_400_000,
            }
        );
        assert_eq!(rate_control(u32::MAX).buffer_size, i32::MAX);
    }

    #[test]
    fn keyframes_missing_parameter_sets_get_the_last_ones() {
        let packet = |data: &[u8], keyframe| EncodedPacket {
            data: data.to_vec(),
            keyframe,
            pts: 0,
        };
        let mut last = Vec::new();
        let mut first = packet(
            &[0, 0, 1, 0x67, 1, 0, 0, 1, 0x68, 2, 0, 0, 1, 0x65, 3],
            true,
        );
        ensure_parameter_sets(&mut first, Codec::H264, &mut last);
        assert_eq!(last, [vec![0x67, 1], vec![0x68, 2]]);

        let mut bare = packet(&[0, 0, 1, 0x65, 4], true);
        ensure_parameter_sets(&mut bare, Codec::H264, &mut last);
        assert_eq!(
            bare.data,
            [0, 0, 0, 1, 0x67, 1, 0, 0, 0, 1, 0x68, 2, 0, 0, 0, 1, 0x65, 4]
        );

        let mut predicted = packet(&[0, 0, 1, 0x41, 5], false);
        ensure_parameter_sets(&mut predicted, Codec::H264, &mut last);
        assert_eq!(predicted.data, [0, 0, 1, 0x41, 5]);
    }

    #[test]
    fn hardware_is_fed_nv12_and_software_planar_yuv() {
        assert_eq!(input_format("h264_nvenc"), AVPixelFormat::AV_PIX_FMT_NV12);
        assert_eq!(input_format("hevc_nvenc"), AVPixelFormat::AV_PIX_FMT_NV12);
        assert_eq!(
            input_format("libopenh264"),
            AVPixelFormat::AV_PIX_FMT_YUV420P
        );
        assert_eq!(input_format("h264_vaapi"), AVPixelFormat::AV_PIX_FMT_NV12);
        assert_eq!(&candidates(Codec::H264)[..2], ["h264_vaapi", "h264_nvenc"]);
    }

    #[test]
    fn encodable_codecs_are_the_ones_an_encoder_opens_for() {
        let codecs = encodable_codecs();
        assert_eq!(
            codecs.contains(&Codec::H264),
            Encoder::new(config()).is_ok()
        );
        let order: Vec<Codec> = Codec::ALL
            .into_iter()
            .filter(|c| codecs.contains(c))
            .collect();
        assert_eq!(codecs, order);
        assert!(std::ptr::eq(codecs, encodable_codecs()), "worked out once");
    }

    #[test]
    fn hevc_has_no_software_encoder() {
        let config = EncoderConfig {
            codec: Codec::Hevc,
            ..config()
        };
        assert_eq!(candidates(Codec::Hevc), ["hevc_vaapi", "hevc_nvenc"]);
        if let Err(e) = Encoder::new(config) {
            assert!(matches!(e, Error::NoEncoder { codec: "hevc", .. }), "{e}");
        }
    }

    #[test]
    fn software_h264_round_trips_through_the_decoder() {
        let Some(mut encoder) = software_encoder() else {
            return;
        };
        let mut decoder = Decoder::new(Codec::H264).unwrap();
        let mut pictures = Vec::new();
        for i in 0..5 {
            let data = picture(16 + 16 * i);
            let pts = 1_000 + i64::try_from(i).unwrap();
            for packet in encoder.encode(&input(&data), pts, false).unwrap() {
                assert_eq!(packet.pts, pts, "packet comes back with its timestamp");
                pictures.extend(decoder.decode(&packet.data, packet.pts).unwrap());
            }
        }
        assert_eq!(pictures.len(), 5);
        for (i, picture) in pictures.iter().enumerate() {
            assert_eq!((picture.width, picture.height), (WIDTH, HEIGHT));
            // Full-range grey 64 and 200 in BT.709 limited range.
            let block_x = 16 + 16 * i + 16;
            let background = luma(&picture.data, 4, 4);
            let block = luma(&picture.data, block_x, 48);
            assert!(background.abs_diff(71) <= 6, "background {background}");
            assert!(block.abs_diff(188) <= 6, "block {block}");
        }
    }
}

#[cfg(all(test, target_os = "windows"))]
mod windows_tests {
    use super::*;

    const WIDTH: u32 = 1280;
    const HEIGHT: u32 = 1024;

    /// A grey BGRx picture with a lighter block at `x`.
    fn picture(x: usize) -> Vec<u8> {
        let (w, h) = (WIDTH as usize, HEIGHT as usize);
        let mut data = vec![64; w * h * 4];
        for row in 300..500 {
            data[(row * w + x) * 4..(row * w + x + 200) * 4].fill(200);
        }
        data
    }

    /// The last change on a screen that then goes still has to reach the
    /// viewer, and no later picture comes along to push it out.
    #[test]
    fn windows_own_encoder_returns_each_picture_at_once() {
        let config = EncoderConfig {
            codec: Codec::H264,
            width: WIDTH,
            height: HEIGHT,
            frame_rate: 60,
            bitrate_kbps: 8_000,
        };
        let mut encoder = Encoder::open(WINDOWS_H264, config).unwrap();
        for i in 0..12_u8 {
            let input = Input {
                data: &picture(40 * usize::from(i)),
                width: WIDTH,
                height: HEIGHT,
                stride: WIDTH as usize * 4,
                format: InputFormat::Bgrx,
            };
            let pts = 1_000 + i64::from(i);
            let packets = encoder.encode(&input, pts, i == 6).unwrap();
            assert_eq!(packets.len(), 1, "picture {i}");
            let packet = &packets[0];
            assert_eq!(packet.pts, pts);
            assert_eq!(packet.keyframe, i == 0 || i == 6, "picture {i}");
            assert_eq!(
                annexb::has_parameter_sets(&packet.data, Codec::H264),
                packet.keyframe
            );
        }
        assert_eq!(encoder.finish().unwrap(), []);
    }
}
