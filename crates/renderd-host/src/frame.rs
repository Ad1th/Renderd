//! Captured frames in system memory.
//!
//! On macOS the screen arrives as an `IOSurface` that goes to the encoder
//! without a copy. Elsewhere capture hands over the pixels in an ordinary
//! buffer, described by a [`RawFrame`].

use bytes::Bytes;

use crate::error::HostError;

/// Pixel layout of a [`RawFrame`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RawFormat {
    /// Blue, green, red and one unused byte per pixel.
    Bgrx,
    /// Blue, green, red and alpha per pixel.
    Bgra,
    /// Red, green, blue and one unused byte per pixel.
    Rgbx,
    /// Red, green, blue and alpha per pixel.
    Rgba,
    /// A full-size luma plane, then a half-size plane of interleaved Cb and Cr.
    Nv12,
}

impl RawFormat {
    /// Bytes per pixel of a packed format, or `None` for a planar one.
    #[must_use]
    pub const fn bytes_per_pixel(self) -> Option<u32> {
        match self {
            Self::Bgrx | Self::Bgra | Self::Rgbx | Self::Rgba => Some(4),
            Self::Nv12 => None,
        }
    }
}

/// One captured picture in system memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawFrame {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Bytes from the start of one row to the start of the next. For
    /// [`RawFormat::Nv12`] this is the stride of both planes.
    pub stride: u32,
    /// How the pixels are laid out.
    pub format: RawFormat,
    /// The pixels.
    pub data: Bytes,
    /// Capture time in nanoseconds.
    pub pts_ns: i64,
}

impl RawFrame {
    /// The fewest bytes `data` must hold for the size, stride and format.
    #[must_use]
    pub const fn required_len(&self) -> usize {
        let stride = self.stride as usize;
        let height = self.height as usize;
        match self.format {
            RawFormat::Nv12 => stride * height + stride * height.div_ceil(2),
            _ => stride * height,
        }
    }

    /// Checks that the frame is not empty, that a row fits in the stride and
    /// that `data` is long enough.
    ///
    /// # Errors
    ///
    /// Returns [`HostError::Initialization`] naming the first problem found.
    pub fn validate(&self) -> Result<(), HostError> {
        if self.width == 0 || self.height == 0 {
            return Err(HostError::Initialization(format!(
                "empty frame: {}x{}",
                self.width, self.height
            )));
        }
        let row_bytes =
            u64::from(self.width) * u64::from(self.format.bytes_per_pixel().unwrap_or(1));
        if u64::from(self.stride) < row_bytes {
            return Err(HostError::Initialization(format!(
                "stride {} is shorter than a row of {row_bytes} bytes",
                self.stride
            )));
        }
        if self.data.len() < self.required_len() {
            return Err(HostError::Initialization(format!(
                "frame holds {} bytes, needs {}",
                self.data.len(),
                self.required_len()
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(format: RawFormat, width: u32, height: u32, stride: u32, len: usize) -> RawFrame {
        RawFrame {
            width,
            height,
            stride,
            format,
            data: Bytes::from(vec![0; len]),
            pts_ns: 0,
        }
    }

    #[test]
    fn packed_frame_needs_stride_times_height() {
        let f = frame(RawFormat::Bgrx, 4, 2, 16, 32);
        assert_eq!(f.required_len(), 32);
        assert!(f.validate().is_ok());
    }

    #[test]
    fn nv12_needs_a_half_height_chroma_plane() {
        let f = frame(RawFormat::Nv12, 4, 3, 4, 20);
        assert_eq!(f.required_len(), 12 + 8);
        assert!(f.validate().is_ok());
        assert!(frame(RawFormat::Nv12, 4, 3, 4, 19).validate().is_err());
    }

    #[test]
    fn short_stride_is_refused() {
        assert!(frame(RawFormat::Rgba, 4, 2, 15, 64).validate().is_err());
    }

    #[test]
    fn short_buffer_is_refused() {
        assert!(frame(RawFormat::Bgra, 4, 2, 16, 31).validate().is_err());
    }

    #[test]
    fn empty_frame_is_refused() {
        assert!(frame(RawFormat::Bgrx, 0, 2, 16, 32).validate().is_err());
    }
}
