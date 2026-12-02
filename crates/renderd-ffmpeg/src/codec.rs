//! The video codecs Renderd streams.

use ffmpeg_sys_next::AVCodecID;

/// A video codec the host and viewer can negotiate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Codec {
    /// H.264 / AVC.
    H264,
    /// H.265 / HEVC.
    Hevc,
}

impl Codec {
    /// Both codecs, in the order the host prefers to encode them.
    pub const ALL: [Self; 2] = [Self::Hevc, Self::H264];

    /// Parses a codec name as it appears in the session handshake, ignoring
    /// case and accepting the common aliases.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name.to_ascii_lowercase().as_str() {
            "h264" | "avc" | "avc1" => Some(Self::H264),
            "hevc" | "h265" | "hvc1" | "hev1" => Some(Self::Hevc),
            _ => None,
        }
    }

    /// The name the session handshake uses for this codec.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::H264 => "h264",
            Self::Hevc => "hevc",
        }
    }

    /// FFmpeg's identifier for this codec.
    pub(crate) const fn id(self) -> AVCodecID {
        match self {
            Self::H264 => AVCodecID::AV_CODEC_ID_H264,
            Self::Hevc => AVCodecID::AV_CODEC_ID_HEVC,
        }
    }
}

impl std::fmt::Display for Codec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip_and_aliases_parse() {
        for codec in Codec::ALL {
            assert_eq!(Codec::from_name(codec.name()), Some(codec));
        }
        assert_eq!(Codec::from_name("AVC1"), Some(Codec::H264));
        assert_eq!(Codec::from_name("H265"), Some(Codec::Hevc));
        assert_eq!(Codec::from_name("vp9"), None);
    }
}
