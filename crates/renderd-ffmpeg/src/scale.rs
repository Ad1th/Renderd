//! Pixel format conversion and scaling with swscale.
//!
//! Renderd's pictures are BT.709 limited range throughout: that is how the
//! macOS host tags its stream and what the viewer's renderers assume. RGB
//! captures are converted with that matrix, and YUV pictures keep their
//! values and only change layout, bit depth or size.

use std::ptr;

use ff::AVPixelFormat;
use ffmpeg_sys_next as ff;

use crate::error::check;
use crate::raw::Frame;
use crate::Error;

/// Bilinear scaling. FFmpeg 7 names this flag as a constant and FFmpeg 8 as
/// a member of `SwsFlags`; the value, 2, is the same in both.
const SWS_BILINEAR: i32 = 2;

/// A picture to convert from: up to four planes with their strides.
#[derive(Debug, Clone, Copy)]
pub struct Image {
    /// Pixel layout of the planes.
    pub format: AVPixelFormat,
    /// Width in pixels.
    pub width: i32,
    /// Height in pixels.
    pub height: i32,
    /// Start of each plane; unused planes are null.
    pub planes: [*const u8; 4],
    /// Bytes from one row to the next, per plane.
    pub strides: [i32; 4],
}

impl Image {
    /// Describes the picture held by `frame`.
    ///
    /// # Safety
    /// `frame` must hold a picture in system memory that outlives every use
    /// of the returned description.
    pub unsafe fn of_frame(frame: &ff::AVFrame) -> Result<Self, Error> {
        let format = pixel_format(frame.format)?;
        Ok(Self {
            format,
            width: frame.width,
            height: frame.height,
            planes: [
                frame.data[0].cast_const(),
                frame.data[1].cast_const(),
                frame.data[2].cast_const(),
                frame.data[3].cast_const(),
            ],
            strides: [
                frame.linesize[0],
                frame.linesize[1],
                frame.linesize[2],
                frame.linesize[3],
            ],
        })
    }
}

/// The settings a swscale context was built for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Setup {
    src: (i32, i32, AVPixelFormat),
    dst: (i32, i32, AVPixelFormat),
}

/// A swscale context, rebuilt only when the source or destination changes.
pub struct Scaler {
    ctx: *mut ff::SwsContext,
    setup: Option<Setup>,
}

// SAFETY: the context is owned here and used only through `&mut self`.
unsafe impl Send for Scaler {}

impl Default for Scaler {
    fn default() -> Self {
        Self::new()
    }
}

impl Scaler {
    /// A scaler with no context yet; the first conversion builds one.
    pub const fn new() -> Self {
        Self {
            ctx: ptr::null_mut(),
            setup: None,
        }
    }

    /// Converts `src` into `dst`, scaling to `dst`'s size. `dst` must
    /// already have its format and size set and its buffers allocated.
    pub fn convert(&mut self, src: &Image, dst: &mut Frame) -> Result<(), Error> {
        // SAFETY: `dst` is a live frame owned by the caller.
        let d = unsafe { &*dst.as_ptr() };
        let setup = Setup {
            src: (src.width, src.height, src.format),
            dst: (d.width, d.height, pixel_format(d.format)?),
        };
        self.prepare(setup)?;
        // SAFETY: the context was built for exactly these sizes and formats,
        // `src` describes readable planes of that picture (the caller's
        // contract on `Image`), and `dst`'s buffers were allocated for its
        // own format and size.
        let rows = unsafe {
            ff::sws_scale(
                self.ctx,
                src.planes.as_ptr(),
                src.strides.as_ptr(),
                0,
                src.height,
                d.data.as_ptr().cast(),
                d.linesize.as_ptr(),
            )
        };
        check("sws_scale", rows).map(|_| ())
    }

    fn prepare(&mut self, setup: Setup) -> Result<(), Error> {
        if self.setup == Some(setup) {
            return Ok(());
        }
        self.free();
        let (sw, sh, sf) = setup.src;
        let (dw, dh, df) = setup.dst;
        // SAFETY: plain values; a null result is handled below.
        self.ctx = unsafe {
            ff::sws_getContext(
                sw,
                sh,
                sf,
                dw,
                dh,
                df,
                SWS_BILINEAR,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null(),
            )
        };
        if self.ctx.is_null() {
            return Err(Error::InvalidInput(format!(
                "swscale cannot convert {sw}x{sh} {sf:?} to {dw}x{dh} {df:?}"
            )));
        }
        // SAFETY: the context is live; the coefficient tables are static.
        let ret = unsafe {
            let bt709 = ff::sws_getCoefficients(ff::SWS_CS_ITU709);
            // RGB input is full range; YUV input is already limited range.
            let src_full = i32::from(is_rgb(sf));
            ff::sws_setColorspaceDetails(self.ctx, bt709, src_full, bt709, 0, 0, 1 << 16, 1 << 16)
        };
        check("sws_setColorspaceDetails", ret)?;
        self.setup = Some(setup);
        Ok(())
    }

    fn free(&mut self) {
        // SAFETY: `self.ctx` is null or a context owned here.
        unsafe { ff::sws_freeContext(self.ctx) };
        self.ctx = ptr::null_mut();
        self.setup = None;
    }
}

impl Drop for Scaler {
    fn drop(&mut self) {
        self.free();
    }
}

/// Allocates `frame`'s buffers for a `width` x `height` picture in `format`,
/// replacing whatever it held.
pub fn alloc_frame(
    frame: &mut Frame,
    format: AVPixelFormat,
    width: i32,
    height: i32,
) -> Result<(), Error> {
    frame.unref();
    // SAFETY: the frame is owned by the caller and was just emptied.
    unsafe {
        let f = &mut *frame.as_ptr();
        f.format = format as i32;
        f.width = width;
        f.height = height;
        check("av_frame_get_buffer", ff::av_frame_get_buffer(f, 0)).map(|_| ())
    }
}

/// The `AVPixelFormat` with value `raw` (as `AVFrame::format` stores it),
/// if this FFmpeg has such a format.
pub fn pixel_format(raw: i32) -> Result<AVPixelFormat, Error> {
    if (0..AVPixelFormat::AV_PIX_FMT_NB as i32).contains(&raw) {
        // SAFETY: FFmpeg numbers its pixel formats contiguously up to
        // AV_PIX_FMT_NB, and the generated `#[repr(i32)]` enum lists every
        // one of them from the same headers.
        Ok(unsafe { std::mem::transmute::<i32, AVPixelFormat>(raw) })
    } else {
        Err(Error::InvalidInput(format!("unknown pixel format {raw}")))
    }
}

/// Whether `format` stores RGB rather than YUV.
fn is_rgb(format: AVPixelFormat) -> bool {
    // SAFETY: av_pix_fmt_desc_get accepts any format.
    let desc = unsafe { ff::av_pix_fmt_desc_get(format) };
    // SAFETY: a non-null descriptor is static data.
    !desc.is_null() && unsafe { (*desc).flags } & (ff::AV_PIX_FMT_FLAG_RGB as u64) != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Converts one 4x2 BGRX picture of a single colour to NV12 and returns
    /// the (Y, Cb, Cr) of its first pixel.
    fn bgrx_to_nv12(bgrx: [u8; 4]) -> (u8, u8, u8) {
        let pixels: Vec<u8> = bgrx.repeat(4 * 2);
        let src = Image {
            format: AVPixelFormat::AV_PIX_FMT_BGR0,
            width: 4,
            height: 2,
            planes: [pixels.as_ptr(), ptr::null(), ptr::null(), ptr::null()],
            strides: [16, 0, 0, 0],
        };
        let mut dst = Frame::alloc().unwrap();
        alloc_frame(&mut dst, AVPixelFormat::AV_PIX_FMT_NV12, 4, 2).unwrap();
        let mut scaler = Scaler::new();
        scaler.convert(&src, &mut dst).unwrap();
        // SAFETY: the frame holds a 4x2 NV12 picture.
        unsafe {
            let f = &*dst.as_ptr();
            (*f.data[0], *f.data[1], *f.data[1].add(1))
        }
    }

    #[test]
    fn rgb_is_converted_with_the_bt709_limited_range_matrix() {
        // White and black land on the limited-range end points.
        assert_eq!(bgrx_to_nv12([255, 255, 255, 0]), (235, 128, 128));
        assert_eq!(bgrx_to_nv12([0, 0, 0, 0]), (16, 128, 128));
        // Pure red: BT.709 gives Y 63, Cb 102, Cr 240 (BT.601 would give
        // Y 81 and Cb 90), which is what the viewer's renderer inverts.
        let (y, cb, cr) = bgrx_to_nv12([0, 0, 255, 0]);
        assert!(y.abs_diff(63) <= 1 && cb.abs_diff(102) <= 1 && cr.abs_diff(240) <= 1);
    }

    #[test]
    fn a_context_is_reused_until_the_setup_changes() {
        let mut scaler = Scaler::new();
        let setup = Setup {
            src: (4, 2, AVPixelFormat::AV_PIX_FMT_BGR0),
            dst: (4, 2, AVPixelFormat::AV_PIX_FMT_NV12),
        };
        scaler.prepare(setup).unwrap();
        let first = scaler.ctx;
        scaler.prepare(setup).unwrap();
        assert_eq!(scaler.ctx, first);
        scaler
            .prepare(Setup {
                dst: (2, 2, AVPixelFormat::AV_PIX_FMT_NV12),
                ..setup
            })
            .unwrap();
        assert_eq!(scaler.setup.unwrap().dst.0, 2);
    }

    #[test]
    fn unknown_pixel_formats_are_refused() {
        assert!(pixel_format(-1).is_err());
        assert!(pixel_format(100_000).is_err());
        assert_eq!(pixel_format(23).unwrap(), AVPixelFormat::AV_PIX_FMT_NV12);
    }
}
