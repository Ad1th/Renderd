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

/// Where a picture goes inside a larger one of another shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Placement {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

/// Fits a `src` picture into a `dst` one: its shape kept, as large as
/// possible, in the middle. Everything is even, as 4:2:0 chroma needs.
///
/// A picture within 2% of `dst`'s shape fills it. The encoder's smaller sizes
/// are rounded to multiples of 16, and a black line one or two pixels wide
/// would be more visible than that stretch.
fn place(src: (i32, i32), dst: (i32, i32)) -> Placement {
    let (sw, sh) = (i64::from(src.0.max(1)), i64::from(src.1.max(1)));
    let (dw, dh) = (i64::from(dst.0), i64::from(dst.1));
    let (w, h) = if sw * dh > dw * sh {
        (dw, sh * dw / sw)
    } else {
        (sw * dh / sh, dh)
    };
    if (dw - w) * 50 <= dw && (dh - h) * 50 <= dh {
        let (width, height) = dst;
        return Placement {
            x: 0,
            y: 0,
            width,
            height,
        };
    }
    // Never larger than `dst`, which came in as `i32`.
    let even = |v: i64| i32::try_from(v & !1).unwrap_or(0);
    let (width, height) = (even(w).max(2), even(h).max(2));
    Placement {
        x: even((dw - i64::from(width)) / 2),
        y: even((dh - i64::from(height)) / 2),
        width,
        height,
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
    /// The size and placement the destination has black bars for.
    bars: Option<(i32, i32, Placement)>,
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
            bars: None,
        }
    }

    /// Converts `src` into `dst`, scaling it to fit. A picture of another
    /// shape keeps it and gets black bars (see [`place`]). `dst` must already
    /// have its format and size set and its buffers allocated, and must keep
    /// its contents between calls, because the bars are drawn once.
    pub fn convert(&mut self, src: &Image, dst: &mut Frame) -> Result<(), Error> {
        // SAFETY: `dst` is a live frame owned by the caller.
        let d = unsafe { &*dst.as_ptr() };
        let format = pixel_format(d.format)?;
        let at = place((src.width, src.height), (d.width, d.height));
        let setup = Setup {
            src: (src.width, src.height, src.format),
            dst: (at.width, at.height, format),
        };
        self.prepare(setup)?;
        if (at.width, at.height) == (d.width, d.height) {
            self.bars = None;
        } else if self.bars != Some((d.width, d.height, at)) {
            fill_black(d, format)?;
            self.bars = Some((d.width, d.height, at));
        }
        let planes = planes_at(d, format, at.x, at.y)?;
        // SAFETY: the context was built for exactly these sizes and formats,
        // `src` describes readable planes of that picture (the caller's
        // contract on `Image`), and `dst`'s buffers were allocated for its
        // own format and size, which `at` lies inside.
        let rows = unsafe {
            ff::sws_scale(
                self.ctx,
                src.planes.as_ptr(),
                src.strides.as_ptr(),
                0,
                src.height,
                planes.as_ptr(),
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

/// Paints all of `frame` black, in limited range.
fn fill_black(frame: &ff::AVFrame, format: AVPixelFormat) -> Result<(), Error> {
    let planes = [frame.data[0], frame.data[1], frame.data[2], frame.data[3]];
    let strides = [0, 1, 2, 3].map(|i: usize| frame.linesize[i] as isize);
    // SAFETY: the planes and strides describe the frame's own buffers, which
    // were allocated for this format and size.
    check("av_image_fill_black", unsafe {
        ff::av_image_fill_black(
            planes.as_ptr().cast(),
            strides.as_ptr(),
            format,
            ff::AVColorRange::AVCOL_RANGE_MPEG,
            frame.width,
            frame.height,
        )
    })
    .map(|_| ())
}

/// The start of each of `frame`'s planes at pixel (`x`, `y`), both even.
fn planes_at(
    frame: &ff::AVFrame,
    format: AVPixelFormat,
    x: i32,
    y: i32,
) -> Result<[*mut u8; 4], Error> {
    let mut planes = [frame.data[0], frame.data[1], frame.data[2], frame.data[3]];
    // SAFETY: av_pix_fmt_desc_get accepts any format; a non-null descriptor
    // is static data.
    let desc = unsafe { ff::av_pix_fmt_desc_get(format).as_ref() }
        .ok_or_else(|| Error::InvalidInput(format!("no description of {format:?}")))?;
    let mut moved = [false; 4];
    let components = desc.comp.iter().take(usize::from(desc.nb_components));
    for (i, component) in components.enumerate() {
        let plane = usize::try_from(component.plane).unwrap_or(0);
        if std::mem::replace(&mut moved[plane], true) {
            continue;
        }
        // Components 1 and 2 are the chroma, stored at a lower resolution.
        let (x, y) = if matches!(i, 1 | 2) {
            (x >> desc.log2_chroma_w, y >> desc.log2_chroma_h)
        } else {
            (x, y)
        };
        let offset = y as isize * frame.linesize[plane] as isize + (x * component.step) as isize;
        // SAFETY: (x, y) lies inside the picture, so the offset stays inside
        // this plane's buffer.
        planes[plane] = unsafe { planes[plane].offset(offset) };
    }
    Ok(planes)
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
    fn a_picture_keeps_its_shape_in_the_middle() {
        let at = |x, y, width, height| Placement {
            x,
            y,
            width,
            height,
        };
        // 16:9 on a 16:10 and on a 4:3 screen, pixel for pixel where it fits.
        assert_eq!(place((1920, 1080), (1920, 1200)), at(0, 60, 1920, 1080));
        assert_eq!(place((2560, 1440), (2560, 1664)), at(0, 112, 2560, 1440));
        assert_eq!(place((1366, 768), (1024, 768)), at(0, 96, 1024, 574));
        // 4:3 on a wide screen.
        assert_eq!(place((1024, 768), (1920, 1080)), at(240, 0, 1440, 1080));
        // The same shape, or nearly, fills it.
        assert_eq!(place((3840, 2160), (1920, 1080)), at(0, 0, 1920, 1080));
        assert_eq!(place((1366, 768), (1920, 1080)), at(0, 0, 1920, 1080));
        assert_eq!(place((1920, 1080), (960, 544)), at(0, 0, 960, 544));
    }

    #[test]
    fn bars_are_black_in_every_encoder_format() {
        // White, twice as wide as high, in a square.
        let pixels = [255_u8; 32 * 16 * 4];
        let src = Image {
            format: AVPixelFormat::AV_PIX_FMT_BGR0,
            width: 32,
            height: 16,
            planes: [pixels.as_ptr(), ptr::null(), ptr::null(), ptr::null()],
            strides: [32 * 4, 0, 0, 0],
        };
        for format in [
            AVPixelFormat::AV_PIX_FMT_NV12,
            AVPixelFormat::AV_PIX_FMT_YUV420P,
        ] {
            let mut dst = Frame::alloc().unwrap();
            alloc_frame(&mut dst, format, 32, 32).unwrap();
            Scaler::new().convert(&src, &mut dst).unwrap();
            // SAFETY: the frame holds a 32x32 4:2:0 picture.
            let (rows, chroma) = unsafe {
                let f = &*dst.as_ptr();
                let at = |plane: usize, x: isize, y: isize| {
                    *f.data[plane].offset(y * f.linesize[plane] as isize + x)
                };
                let luma = |y| at(0, 31, y);
                let chroma = |y| at(1, 15, y);
                (
                    [0, 7, 8, 23, 24, 31].map(luma),
                    [0, 3, 4, 11, 12, 15].map(chroma),
                )
            };
            assert_eq!(rows, [16, 16, 235, 235, 16, 16], "{format:?}");
            assert_eq!(chroma, [128; 6], "{format:?}");
        }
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
