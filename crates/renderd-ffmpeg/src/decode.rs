//! H.264 and HEVC decoding into packed NV12, on the GPU through VA-API
//! when it can.

use std::ptr;
use std::sync::OnceLock;

use ff::AVPixelFormat;
use ffmpeg_sys_next as ff;

use crate::error::check;
use crate::nv12::{self, Plane};
use crate::raw::{CodecContext, Frame, Packet};
use crate::scale::{alloc_frame, Image, Scaler};
use crate::{Codec, Error, VaapiDevice};

/// One decoded picture, in the packed NV12 layout of [`crate::nv12`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    /// Width in pixels, after the stream's cropping.
    pub width: u32,
    /// Height in pixels, after the stream's cropping.
    pub height: u32,
    /// The timestamp handed in with the packet this picture came from.
    pub pts: i64,
    /// Packed NV12 bytes.
    pub data: Vec<u8>,
    /// Whether the GPU decoded it.
    pub hardware: bool,
}

/// A low-latency H.264 or HEVC decoder.
///
/// Every packet is one complete access unit, and the stream has no
/// reordering, so each packet normally yields its picture straight away.
pub struct Decoder {
    codec: Codec,
    ctx: CodecContext,
    packet: Packet,
    frame: Frame,
    /// Receives a GPU picture copied back to system memory.
    transfer: Frame,
    /// Converts pictures in any other layout (10-bit, 4:4:4) to NV12.
    scaler: Scaler,
    /// Receives such a converted picture.
    converted: Frame,
    /// The VA-API device the context decodes on, if any.
    device: Option<VaapiDevice>,
    /// Whether the last picture came off the GPU.
    hardware: bool,
}

impl std::fmt::Debug for Decoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Decoder")
            .field("codec", &self.codec)
            .field("vaapi", &self.device.is_some())
            .field("hardware", &self.hardware)
            .finish_non_exhaustive()
    }
}

// SAFETY: every method that touches FFmpeg state takes `&mut self`, so a
// shared `&Decoder` only reads plain fields. The viewer's decoder trait needs
// `Sync` for that reason alone.
unsafe impl Sync for Decoder {}

impl Decoder {
    /// Opens a software decoder for `codec`.
    pub fn new(codec: Codec) -> Result<Self, Error> {
        Self::open(codec, None)
    }

    /// Opens a decoder for `codec` that decodes on the GPU through VA-API
    /// when a VA-API device opens and handles the stream, and in software
    /// otherwise.
    pub fn with_hardware(codec: Codec) -> Result<Self, Error> {
        crate::route_logs_to_tracing();
        match VaapiDevice::open() {
            Ok(device) => Self::open(codec, Some(device)),
            Err(e) => {
                tracing::info!(%codec, "No VA-API device ({e}); decoding in software");
                Self::new(codec)
            }
        }
    }

    fn open(codec: Codec, device: Option<VaapiDevice>) -> Result<Self, Error> {
        crate::route_logs_to_tracing();
        Ok(Self {
            codec,
            ctx: open_context(codec, device.as_ref())?,
            packet: Packet::alloc()?,
            frame: Frame::alloc()?,
            transfer: Frame::alloc()?,
            scaler: Scaler::new(),
            converted: Frame::alloc()?,
            device,
            hardware: false,
        })
    }

    /// Whether the last picture was decoded on the GPU.
    ///
    /// A VA-API device does not guarantee it: FFmpeg falls back to software
    /// by itself when the GPU has no decoder for the stream's profile.
    #[must_use]
    pub const fn is_hardware(&self) -> bool {
        self.hardware
    }

    /// The codec this decoder was opened for.
    #[must_use]
    pub const fn codec(&self) -> Codec {
        self.codec
    }

    /// Decodes one access unit and returns every picture that came out.
    ///
    /// `pts` comes back on the picture decoded from this packet.
    ///
    /// If VA-API fails mid-stream the decoder switches to software for good
    /// and returns the error: the new software context has no reference
    /// pictures, so the caller must get a keyframe to it, exactly as after
    /// any other decode error.
    pub fn decode(&mut self, packet: &[u8], pts: i64) -> Result<Vec<Picture>, Error> {
        match self.decode_packet(packet, pts) {
            Err(e) if self.device.is_some() && is_hardware_failure(&e) => {
                tracing::warn!(codec = %self.codec, "VA-API decode failed ({e}); switching to software");
                self.device = None;
                self.hardware = false;
                self.ctx = open_context(self.codec, None)?;
                Err(e)
            }
            result => result,
        }
    }

    fn decode_packet(&mut self, packet: &[u8], pts: i64) -> Result<Vec<Picture>, Error> {
        let mut pictures = Vec::new();
        if packet.is_empty() {
            return Ok(pictures);
        }
        self.packet.fill(packet)?;
        // SAFETY: the packet was just filled; the context is open.
        unsafe { (*self.packet.as_ptr()).pts = pts };
        let mut ret = self.send();
        if ret == ff::AVERROR(ff::EAGAIN) {
            // Output is waiting; take it and offer the packet again.
            self.drain(&mut pictures)?;
            ret = self.send();
        }
        self.packet.unref();
        check("avcodec_send_packet", ret)?;
        self.drain(&mut pictures)?;
        Ok(pictures)
    }

    /// Drops every reference picture and anything buffered, so the next
    /// packet must be a keyframe.
    pub fn flush(&mut self) {
        // SAFETY: the context is open.
        unsafe { ff::avcodec_flush_buffers(self.ctx.as_ptr()) };
    }

    fn send(&self) -> i32 {
        // SAFETY: the context is open and the packet is filled.
        unsafe { ff::avcodec_send_packet(self.ctx.as_ptr(), self.packet.as_ptr()) }
    }

    /// Moves every finished picture into `out`.
    fn drain(&mut self, out: &mut Vec<Picture>) -> Result<(), Error> {
        loop {
            // SAFETY: the context is open and the frame is owned here.
            let ret = unsafe { ff::avcodec_receive_frame(self.ctx.as_ptr(), self.frame.as_ptr()) };
            if ret == ff::AVERROR(ff::EAGAIN) || ret == ff::AVERROR_EOF {
                return Ok(());
            }
            check("avcodec_receive_frame", ret)?;
            let picture = self.download();
            self.frame.unref();
            self.transfer.unref();
            out.push(picture?);
        }
    }

    /// Packs the received frame, first copying it back from the GPU if it
    /// was decoded there.
    fn download(&mut self) -> Result<Picture, Error> {
        // SAFETY: avcodec_receive_frame just filled `self.frame`.
        let frame = unsafe { &*self.frame.as_ptr() };
        self.hardware = frame.format == AVPixelFormat::AV_PIX_FMT_VAAPI as i32;
        if is_concealed(frame) {
            return Err(Error::Concealed);
        }
        let pts = if frame.pts == ff::AV_NOPTS_VALUE {
            frame.best_effort_timestamp
        } else {
            frame.pts
        };
        let mut source = if self.hardware {
            // SAFETY: both frames are owned here; the destination is empty,
            // so FFmpeg allocates it in the surface's software format (NV12
            // for 8-bit streams, P010 for 10-bit) and copies the surface in.
            check("av_hwframe_transfer_data", unsafe {
                ff::av_hwframe_transfer_data(self.transfer.as_ptr(), self.frame.as_ptr(), 0)
            })?;
            self.transfer.as_ptr().cast_const()
        } else {
            self.frame.as_ptr().cast_const()
        };
        // SAFETY: `source` is one of this decoder's frames, holding a picture
        // in system memory.
        let picture = unsafe { &*source };
        if !is_packable(picture.format) {
            // SAFETY: as above; the description is used before any unref.
            let image = unsafe { Image::of_frame(picture)? };
            alloc_frame(
                &mut self.converted,
                AVPixelFormat::AV_PIX_FMT_NV12,
                image.width,
                image.height,
            )?;
            self.scaler.convert(&image, &mut self.converted)?;
            source = self.converted.as_ptr();
        }
        // SAFETY: `source` now holds an NV12 or 4:2:0 planar picture in
        // system memory.
        unsafe { pack(&*source, pts, self.hardware) }
    }
}

/// One HEVC Main keyframe, 264x152, used to find out whether the GPU
/// decodes HEVC. It is the first frame of the HEVC test fixture.
const HEVC_PROBE: &[u8] = include_bytes!("hevc_probe.h265");

/// Whether this machine decodes HEVC on its GPU through VA-API.
///
/// HEVC needs roughly a quarter fewer bits than H.264 for the same desktop
/// picture, but decoded in software it can swamp a weak CPU, so the viewer
/// only prefers it when this is true. Answered by actually decoding a
/// keyframe on the device [`Decoder::with_hardware`] would use, which also
/// catches a driver that lists the profile but cannot decode it. The answer
/// is worked out once per process.
pub fn hevc_decodes_in_hardware() -> bool {
    static ANSWER: OnceLock<bool> = OnceLock::new();
    *ANSWER.get_or_init(|| decodes_on(VaapiDevice::open(), Codec::Hevc, HEVC_PROBE))
}

/// Whether `sample`, one keyframe of `codec`, decodes on `device`.
fn decodes_on(device: Result<VaapiDevice, Error>, codec: Codec, sample: &[u8]) -> bool {
    let result = device
        .and_then(|device| Decoder::open(codec, Some(device)))
        .and_then(|mut decoder| decoder.decode(sample, 0));
    match result {
        Ok(pictures) => pictures.iter().any(|p| p.hardware),
        Err(e) => {
            tracing::debug!(%codec, "No hardware decode: {e}");
            false
        }
    }
}

/// Whether the decoder papered over damage in `frame`.
///
/// Such a picture differs from the one the host encoded, and every picture
/// predicted from it inherits the difference, so it is better dropped and a
/// keyframe asked for than shown.
const fn is_concealed(frame: &ff::AVFrame) -> bool {
    frame.decode_error_flags != 0 || frame.flags & ff::AV_FRAME_FLAG_CORRUPT != 0
}

/// Whether `error`, from a decoder running on VA-API, means the hardware
/// path broke rather than the stream.
///
/// Corrupt input is `AVERROR_INVALIDDATA` whichever path decodes it, and a
/// software decoder would fail on it too. Anything else from FFmpeg while
/// the GPU decodes (an I/O error from the driver, a failed surface copy, an
/// allocation failure in the surface pool) is the hardware path's.
fn is_hardware_failure(error: &Error) -> bool {
    error
        .code()
        .is_some_and(|code| code != ff::AVERROR_INVALIDDATA)
}

/// `get_format` callback: VA-API surfaces when the context has a VA-API
/// device and FFmpeg offers them, the stream's software format otherwise.
///
/// FFmpeg only offers the VA-API format while it can set the hardware up
/// for the stream; when that fails it calls back without it, and software
/// decode takes over from there.
unsafe extern "C" fn pick_format(
    ctx: *mut ff::AVCodecContext,
    formats: *const AVPixelFormat,
) -> AVPixelFormat {
    // SAFETY: FFmpeg passes its own live context.
    let has_device = unsafe { !(*ctx).hw_device_ctx.is_null() };
    let mut software = AVPixelFormat::AV_PIX_FMT_NONE;
    for i in 0.. {
        // SAFETY: `formats` is terminated by AV_PIX_FMT_NONE, which ends the
        // loop before reading past it.
        let format = unsafe { *formats.add(i) };
        if format == AVPixelFormat::AV_PIX_FMT_NONE {
            break;
        }
        if format == AVPixelFormat::AV_PIX_FMT_VAAPI && has_device {
            return format;
        }
        // SAFETY: av_pix_fmt_desc_get accepts any format value.
        let desc = unsafe { ff::av_pix_fmt_desc_get(format) };
        // SAFETY: a non-null descriptor is static data.
        let is_hw =
            !desc.is_null() && unsafe { (*desc).flags } & (ff::AV_PIX_FMT_FLAG_HWACCEL as u64) != 0;
        if software == AVPixelFormat::AV_PIX_FMT_NONE && !is_hw {
            software = format;
        }
    }
    if has_device {
        tracing::info!("VA-API cannot decode this stream; decoding in software");
    }
    software
}

/// An `AV_CODEC_FLAG_*` bit as the signed `flags` field stores it.
#[allow(clippy::cast_possible_wrap)] // every such flag is a bit below bit 31
const fn flag(bit: u32) -> i32 {
    bit as i32
}

/// Opens a decoder context for `codec`, tuned for latency, decoding on
/// `device` when one is given.
fn open_context(codec: Codec, device: Option<&VaapiDevice>) -> Result<CodecContext, Error> {
    // SAFETY: looking up a decoder descriptor has no preconditions.
    let decoder = unsafe { ff::avcodec_find_decoder(codec.id()) };
    if decoder.is_null() {
        return Err(Error::Missing(format!("{codec} decoder")));
    }
    let mut ctx = CodecContext::alloc(decoder)?;
    // SAFETY: the context is freshly allocated and not yet opened, which is
    // when these fields may be set.
    unsafe {
        let c = &mut *ctx.as_ptr();
        // Output each picture as soon as it is decoded rather than holding
        // frames back for a reorder the host never does.
        c.flags |= flag(ff::AV_CODEC_FLAG_LOW_DELAY);
        // Never show a picture decoded against missing references: the
        // viewer asks for a keyframe instead.
        c.flags &= !flag(ff::AV_CODEC_FLAG_OUTPUT_CORRUPT);
        c.flags2 |= ff::AV_CODEC_FLAG2_FAST;
        // Slice threads only. Frame threads decode several frames in
        // parallel and so hold each picture back by a frame per thread.
        c.thread_type = ff::FF_THREAD_SLICE;
        c.thread_count = 0;
        if let Some(device) = device {
            c.hw_device_ctx = device.new_ref()?;
            c.get_format = Some(pick_format);
        }
    }
    let mut opts = ptr::null_mut();
    ctx.open(decoder, &mut opts)?;
    Ok(ctx)
}

/// Whether [`pack`] copies `format` directly; anything else is converted to
/// NV12 first.
fn is_packable(format: i32) -> bool {
    [
        AVPixelFormat::AV_PIX_FMT_NV12,
        AVPixelFormat::AV_PIX_FMT_YUV420P,
        AVPixelFormat::AV_PIX_FMT_YUVJ420P,
    ]
    .iter()
    .any(|&f| f as i32 == format)
}

/// The rows of a plane starting at `data` with stride `stride`, long enough
/// for `rows` rows of `row_len` bytes.
///
/// # Safety
/// `data` must point at a plane of at least that many readable rows, which
/// holds for the planes of a decoded frame within its width and height.
unsafe fn plane<'a>(data: *const u8, stride: i32, rows: usize, row_len: usize) -> Plane<'a> {
    let stride = usize::try_from(stride).unwrap_or(0);
    let len = if rows == 0 {
        0
    } else {
        stride * (rows - 1) + row_len
    };
    Plane {
        // SAFETY: per the function's contract.
        data: unsafe { std::slice::from_raw_parts(data, len) },
        stride,
    }
}

/// Copies a decoded frame into a packed NV12 [`Picture`].
///
/// # Safety
/// `frame` must hold a decoded picture in system memory.
unsafe fn pack(frame: &ff::AVFrame, pts: i64, hardware: bool) -> Result<Picture, Error> {
    let width = u32::try_from(frame.width).unwrap_or(0);
    let height = u32::try_from(frame.height).unwrap_or(0);
    let (w, h) = (width as usize, height as usize);
    let rows = nv12::chroma_rows(h);
    let mut data = Vec::new();
    let format = frame.format;
    if format == AVPixelFormat::AV_PIX_FMT_NV12 as i32 {
        // SAFETY: an NV12 frame has a luma plane and an interleaved chroma
        // plane covering its width and height.
        let (luma, chroma) = unsafe {
            (
                plane(frame.data[0], frame.linesize[0], h, w),
                plane(
                    frame.data[1],
                    frame.linesize[1],
                    rows,
                    nv12::chroma_row_len(w),
                ),
            )
        };
        nv12::pack_nv12(luma, chroma, w, h, &mut data)?;
    } else if format == AVPixelFormat::AV_PIX_FMT_YUV420P as i32
        || format == AVPixelFormat::AV_PIX_FMT_YUVJ420P as i32
    {
        let samples = w.div_ceil(2);
        // SAFETY: a 4:2:0 planar frame has a luma plane and two chroma
        // planes of half its size, rounded up.
        let (luma, cb, cr) = unsafe {
            (
                plane(frame.data[0], frame.linesize[0], h, w),
                plane(frame.data[1], frame.linesize[1], rows, samples),
                plane(frame.data[2], frame.linesize[2], rows, samples),
            )
        };
        nv12::pack_yuv420p(luma, cb, cr, w, h, &mut data)?;
    } else {
        return Err(Error::InvalidInput(format!(
            "decoded picture has unsupported pixel format {format}"
        )));
    }
    Ok(Picture {
        width,
        height,
        pts,
        data,
        hardware,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hevc_probe_sample_is_one_keyframe() {
        let mut decoder = Decoder::new(Codec::Hevc).unwrap();
        let pictures = decoder.decode(HEVC_PROBE, 0).unwrap();
        assert_eq!(pictures.len(), 1);
        assert_eq!((pictures[0].width, pictures[0].height), (264, 152));
    }

    #[test]
    fn no_device_means_no_hardware_decode() {
        let missing = VaapiDevice::open_at(Some(std::ffi::OsStr::new("/nonexistent/renderD9")));
        assert!(!decodes_on(missing, Codec::Hevc, HEVC_PROBE));
        // Whatever the machine, the cached answer is stable.
        assert_eq!(hevc_decodes_in_hardware(), hevc_decodes_in_hardware());
    }

    #[test]
    fn damaged_pictures_are_recognised() {
        let frame = Frame::alloc().unwrap();
        // SAFETY: the frame is owned here and only plain fields are set.
        let f = unsafe { &mut *frame.as_ptr() };
        assert!(!is_concealed(f));
        f.decode_error_flags = ff::FF_DECODE_ERROR_CONCEALMENT_ACTIVE;
        assert!(is_concealed(f));
        f.decode_error_flags = 0;
        f.flags = ff::AV_FRAME_FLAG_CORRUPT;
        assert!(is_concealed(f));
        assert!(!is_hardware_failure(&Error::Concealed));
    }

    #[test]
    fn only_non_bitstream_errors_count_as_hardware_failures() {
        assert!(is_hardware_failure(&Error::ffmpeg(
            "avcodec_send_packet",
            ff::AVERROR(ff::EIO)
        )));
        assert!(is_hardware_failure(&Error::ffmpeg(
            "av_hwframe_transfer_data",
            ff::AVERROR(ff::ENOMEM)
        )));
        assert!(!is_hardware_failure(&Error::ffmpeg(
            "avcodec_send_packet",
            ff::AVERROR_INVALIDDATA
        )));
        assert!(!is_hardware_failure(&Error::InvalidInput("format".into())));
    }
}
