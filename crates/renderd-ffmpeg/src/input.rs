//! Captured pictures handed to the encoder.

use std::ptr;

use ff::AVPixelFormat;
use ffmpeg_sys_next as ff;

use crate::scale::Image;
use crate::Error;

/// Pixel layout of an [`Input`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputFormat {
    /// Blue, green, red and one unused byte per pixel.
    Bgrx,
    /// Blue, green, red and alpha per pixel; alpha is ignored.
    Bgra,
    /// Red, green, blue and one unused byte per pixel.
    Rgbx,
    /// Red, green, blue and alpha per pixel; alpha is ignored.
    Rgba,
    /// A full-size luma plane, then a half-size plane of interleaved Cb and
    /// Cr, both with the same stride.
    Nv12,
}

impl InputFormat {
    const fn pixel_format(self) -> AVPixelFormat {
        match self {
            Self::Bgrx => AVPixelFormat::AV_PIX_FMT_BGR0,
            Self::Bgra => AVPixelFormat::AV_PIX_FMT_BGRA,
            Self::Rgbx => AVPixelFormat::AV_PIX_FMT_RGB0,
            Self::Rgba => AVPixelFormat::AV_PIX_FMT_RGBA,
            Self::Nv12 => AVPixelFormat::AV_PIX_FMT_NV12,
        }
    }
}

/// One picture in system memory, as screen capture delivers it.
#[derive(Debug, Clone, Copy)]
pub struct Input<'a> {
    /// The pixels.
    pub data: &'a [u8],
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Bytes from the start of one row to the start of the next.
    pub stride: usize,
    /// How the pixels are laid out.
    pub format: InputFormat,
}

impl Input<'_> {
    /// Describes the planes for swscale, after checking that `data` holds
    /// every row the size and stride call for.
    pub(crate) fn image(&self) -> Result<Image, Error> {
        let invalid = |what: String| Error::InvalidInput(format!("captured frame: {what}"));
        let (width, height) = (self.width as usize, self.height as usize);
        if width == 0 || height == 0 {
            return Err(invalid(format!("empty {width}x{height}")));
        }
        let (row_len, rows) = match self.format {
            InputFormat::Nv12 => (width.next_multiple_of(2), height + height.div_ceil(2)),
            _ => (width * 4, height),
        };
        if self.stride < row_len {
            return Err(invalid(format!(
                "stride {} is shorter than a row of {row_len} bytes",
                self.stride
            )));
        }
        let needed = self.stride * (rows - 1) + row_len;
        if self.data.len() < needed {
            return Err(invalid(format!(
                "{} bytes, needs {needed}",
                self.data.len()
            )));
        }
        let int = |v: usize| i32::try_from(v).map_err(|_| invalid(format!("{v} is too large")));
        let stride = int(self.stride)?;
        let base = self.data.as_ptr();
        let (planes, strides) = match self.format {
            // The chroma plane starts after the last luma row.
            InputFormat::Nv12 => (
                [
                    base,
                    base.wrapping_add(self.stride * height),
                    ptr::null(),
                    ptr::null(),
                ],
                [stride, stride, 0, 0],
            ),
            _ => (
                [base, ptr::null(), ptr::null(), ptr::null()],
                [stride, 0, 0, 0],
            ),
        };
        Ok(Image {
            format: self.format.pixel_format(),
            width: int(width)?,
            height: int(height)?,
            planes,
            strides,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(
        data: &[u8],
        width: u32,
        height: u32,
        stride: usize,
        format: InputFormat,
    ) -> Input<'_> {
        Input {
            data,
            width,
            height,
            stride,
            format,
        }
    }

    #[test]
    fn packed_rows_must_fit_the_stride_and_the_buffer() {
        let data = [0; 64];
        assert!(input(&data, 4, 4, 16, InputFormat::Bgrx).image().is_ok());
        assert!(input(&data, 4, 4, 12, InputFormat::Bgrx).image().is_err());
        assert!(input(&data, 4, 5, 16, InputFormat::Rgba).image().is_err());
        assert!(input(&data, 0, 4, 16, InputFormat::Bgra).image().is_err());
    }

    #[test]
    fn the_last_row_need_not_be_padded_to_the_stride() {
        let data = [0; 3 * 32 + 16];
        let image = input(&data, 4, 4, 32, InputFormat::Rgbx).image().unwrap();
        assert_eq!(image.strides[0], 32);
        assert_eq!(image.format, AVPixelFormat::AV_PIX_FMT_RGB0);
    }

    #[test]
    fn nv12_chroma_follows_the_luma_rows() {
        // 5x3: three luma rows, then two chroma rows of six bytes.
        let data = [0; 8 * 4 + 6];
        let image = input(&data, 5, 3, 8, InputFormat::Nv12).image().unwrap();
        assert_eq!(image.planes[1], data[24..].as_ptr());
        assert_eq!(image.strides[..2], [8, 8]);
        assert!(input(&data[..37], 5, 3, 8, InputFormat::Nv12)
            .image()
            .is_err());
    }
}
