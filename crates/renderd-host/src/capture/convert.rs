//! Turning the pixels of a `PipeWire` video buffer into a frame.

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
pub fn raw_format(format: VideoFormat) -> Option<RawFormat> {
    match format {
        VideoFormat::BGRx => Some(RawFormat::Bgrx),
        VideoFormat::BGRA => Some(RawFormat::Bgra),
        VideoFormat::RGBx => Some(RawFormat::Rgbx),
        VideoFormat::RGBA => Some(RawFormat::Rgba),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
