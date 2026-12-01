//! Turning the pixels of a `PipeWire` video buffer into a frame.
//!
//! The compositor shares its buffers with the host, so each picture is copied
//! out before the buffer goes back. The copy keeps only what is meant to be
//! seen: a compositor may draw into a buffer larger than the screen and mark
//! the visible part with a crop region, and its rows may carry padding past
//! the last pixel. Rows come out packed, with nothing between them.

use bytes::BytesMut;
use pipewire::spa::param::video::VideoFormat;

use crate::frame::RawFormat;

/// The pixel formats capture offers the compositor, most wanted first. All
/// are four bytes a pixel, which every compositor can produce without
/// converting and the encoder takes as they are.
pub const OFFERED_FORMATS: [VideoFormat; 4] = [
    VideoFormat::BGRx,
    VideoFormat::BGRA,
    VideoFormat::RGBx,
    VideoFormat::RGBA,
];

/// The frame format for a negotiated `PipeWire` video format, or `None` for
/// one capture does not handle.
///
/// `PipeWire` names formats by their bytes in memory, as [`RawFormat`] does,
/// so `BGRx` is blue, green, red, then the unused byte.
#[must_use]
pub const fn raw_format(format: VideoFormat) -> Option<RawFormat> {
    match format {
        VideoFormat::BGRx => Some(RawFormat::Bgrx),
        VideoFormat::BGRA => Some(RawFormat::Bgra),
        VideoFormat::RGBx => Some(RawFormat::Rgbx),
        VideoFormat::RGBA => Some(RawFormat::Rgba),
        _ => None,
    }
}

/// A rectangle of pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    /// Left edge.
    pub x: u32,
    /// Top edge.
    pub y: u32,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
}

/// The part of a `width` × `height` picture to keep: the compositor's crop
/// region `(x, y, width, height)` when it gave one, clipped to the picture,
/// or else all of it.
///
/// A crop that is empty or falls outside the picture is ignored rather than
/// producing an empty frame.
#[must_use]
pub fn visible_rect(width: u32, height: u32, crop: Option<(i32, i32, u32, u32)>) -> Rect {
    let whole = Rect {
        x: 0,
        y: 0,
        width,
        height,
    };
    let Some((x, y, crop_width, crop_height)) = crop else {
        return whole;
    };
    let x = u32::try_from(x.max(0)).unwrap_or(0).min(width);
    let y = u32::try_from(y.max(0)).unwrap_or(0).min(height);
    let visible = Rect {
        x,
        y,
        width: crop_width.min(width - x),
        height: crop_height.min(height - y),
    };
    if visible.width == 0 || visible.height == 0 {
        whole
    } else {
        visible
    }
}

/// Bytes from one row to the next: the buffer's own stride when it gives
/// one, or packed rows when it leaves it at zero. A negative stride (rows
/// stored bottom up) is not something a screencast produces, and gives
/// `None`.
#[must_use]
pub fn row_stride(chunk_stride: i32, width: u32, bytes_per_pixel: u32) -> Option<usize> {
    match chunk_stride {
        0 => usize::try_from(width.checked_mul(bytes_per_pixel)?).ok(),
        stride => usize::try_from(stride).ok(),
    }
}

/// Where the picture sits in a buffer's memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    /// Bytes before the first row.
    pub offset: usize,
    /// Bytes from one row to the next.
    pub stride: usize,
    /// Bytes per pixel.
    pub bytes_per_pixel: usize,
}

/// Copies `rect` of the picture in `src` into `out`, with rows packed.
///
/// # Errors
///
/// Returns a description of the problem when a row is wider than the stride
/// or the buffer ends before the last row does; nothing is copied then.
pub fn copy_rect(src: &[u8], layout: Layout, rect: Rect, out: &mut BytesMut) -> Result<(), String> {
    let row_bytes = rect.width as usize * layout.bytes_per_pixel;
    let left = rect.x as usize * layout.bytes_per_pixel;
    if left + row_bytes > layout.stride {
        return Err(format!(
            "a row of {} bytes from byte {left} does not fit the stride of {}",
            row_bytes, layout.stride
        ));
    }
    let first = layout.offset + rect.y as usize * layout.stride + left;
    let rows = rect.height as usize;
    let end = first + rows.saturating_sub(1) * layout.stride + row_bytes;
    if end > src.len() {
        return Err(format!(
            "buffer holds {} bytes, the picture needs {end}",
            src.len()
        ));
    }
    out.clear();
    out.reserve(row_bytes * rows);
    if row_bytes == layout.stride {
        // Packed already: one copy.
        out.extend_from_slice(&src[first..end]);
    } else {
        for row in src[first..].chunks(layout.stride).take(rows) {
            out.extend_from_slice(&row[..row_bytes]);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `width` × `height` picture of one byte per pixel whose value is
    /// `x + 16 * y`, in rows of `stride` with `offset` bytes in front.
    fn picture(width: usize, height: usize, stride: usize, offset: usize) -> Vec<u8> {
        let mut bytes = vec![0xee; offset + stride * height];
        for y in 0..height {
            for x in 0..width {
                bytes[offset + y * stride + x] = u8::try_from(x + 16 * y).unwrap();
            }
        }
        bytes
    }

    fn layout(offset: usize, stride: usize) -> Layout {
        Layout {
            offset,
            stride,
            bytes_per_pixel: 1,
        }
    }

    fn rect(x: u32, y: u32, width: u32, height: u32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn test_offered_formats_all_map_to_frame_formats() {
        let mapped: Vec<_> = OFFERED_FORMATS.iter().map(|&f| raw_format(f)).collect();
        assert_eq!(
            mapped,
            [
                Some(RawFormat::Bgrx),
                Some(RawFormat::Bgra),
                Some(RawFormat::Rgbx),
                Some(RawFormat::Rgba)
            ]
        );
        assert_eq!(raw_format(VideoFormat::NV12), None);
        assert_eq!(raw_format(VideoFormat::RGB), None);
    }

    #[test]
    fn test_no_crop_keeps_the_whole_picture() {
        assert_eq!(visible_rect(1920, 1080, None), rect(0, 0, 1920, 1080));
    }

    #[test]
    fn test_crop_is_kept_and_clipped_to_the_picture() {
        assert_eq!(
            visible_rect(1920, 1080, Some((10, 20, 800, 600))),
            rect(10, 20, 800, 600)
        );
        assert_eq!(
            visible_rect(1920, 1080, Some((1800, 1000, 800, 600))),
            rect(1800, 1000, 120, 80)
        );
        assert_eq!(
            visible_rect(1920, 1080, Some((-5, -5, 100, 100))),
            rect(0, 0, 100, 100)
        );
    }

    #[test]
    fn test_empty_or_outside_crop_is_ignored() {
        let whole = rect(0, 0, 640, 480);
        assert_eq!(visible_rect(640, 480, Some((0, 0, 0, 480))), whole);
        assert_eq!(visible_rect(640, 480, Some((700, 0, 10, 10))), whole);
    }

    #[test]
    fn test_stride_comes_from_the_buffer_or_the_width() {
        assert_eq!(row_stride(7680, 1920, 4), Some(7680));
        assert_eq!(row_stride(8192, 1920, 4), Some(8192));
        assert_eq!(row_stride(0, 1920, 4), Some(7680));
        assert_eq!(row_stride(-7680, 1920, 4), None);
    }

    #[test]
    fn test_packed_picture_is_copied_whole() {
        let src = picture(4, 3, 4, 0);
        let mut out = BytesMut::new();
        copy_rect(&src, layout(0, 4), rect(0, 0, 4, 3), &mut out).unwrap();
        assert_eq!(&out[..], &src[..]);
    }

    #[test]
    fn test_row_padding_is_dropped() {
        let src = picture(4, 3, 8, 0);
        let mut out = BytesMut::new();
        copy_rect(&src, layout(0, 8), rect(0, 0, 4, 3), &mut out).unwrap();
        assert_eq!(&out[..], &[0, 1, 2, 3, 16, 17, 18, 19, 32, 33, 34, 35]);
    }

    #[test]
    fn test_crop_and_offset_pick_the_right_pixels() {
        let src = picture(6, 4, 8, 5);
        let mut out = BytesMut::from(&b"stale"[..]);
        copy_rect(&src, layout(5, 8), rect(2, 1, 3, 2), &mut out).unwrap();
        assert_eq!(&out[..], &[18, 19, 20, 34, 35, 36]);
    }

    #[test]
    fn test_four_byte_pixels_copy_whole_pixels() {
        // Two pixels a row, four bytes each, rows padded to 12 bytes.
        let src: Vec<u8> = (0..24).collect();
        let layout = Layout {
            offset: 0,
            stride: 12,
            bytes_per_pixel: 4,
        };
        let mut out = BytesMut::new();
        copy_rect(&src, layout, rect(1, 0, 1, 2), &mut out).unwrap();
        assert_eq!(&out[..], &[4, 5, 6, 7, 16, 17, 18, 19]);
    }

    #[test]
    fn test_short_buffer_or_narrow_stride_is_refused() {
        let src = picture(4, 3, 4, 0);
        let mut out = BytesMut::new();
        assert!(copy_rect(&src[..11], layout(0, 4), rect(0, 0, 4, 3), &mut out).is_err());
        assert!(copy_rect(&src, layout(1, 4), rect(0, 0, 4, 3), &mut out).is_err());
        assert!(copy_rect(&src, layout(0, 4), rect(1, 0, 4, 3), &mut out).is_err());
    }
}
