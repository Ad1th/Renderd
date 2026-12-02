//! Direct3D 12 video decoding subsystem module (`renderd-viewer/src/decode/`).

pub mod d3d12_decode;
#[cfg(target_os = "linux")]
pub mod ffmpeg_decode;
pub mod mf_decode;
pub mod videotoolbox_decode;

pub use d3d12_decode::D3D12Decoder;
#[cfg(target_os = "linux")]
pub use ffmpeg_decode::FfmpegDecoder;
pub use mf_decode::MediaFoundationDecoder;
pub use videotoolbox_decode::VideoToolboxDecoder;

/// Codecs this build can decode, most preferred first.
///
/// The host picks the first entry it can encode, so the order here is what actually
/// decides the wire format. On Windows H.264 leads by default: the Media Foundation
/// H.264 decoder ships with every Windows 10 and later install, whereas HEVC decoding
/// needs the HEVC Video Extensions from the Store and is absent on a stock machine.
/// Offering HEVC first there produces a stream that connects and then shows nothing.
/// On Linux H.264 leads too: without VA-API the stream is decoded in software, where
/// HEVC costs several times the CPU of H.264 for the same picture.
/// [`codecs_for`] puts HEVC first where it is known to decode on the GPU.
#[must_use]
pub fn preferred_codecs() -> Vec<String> {
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    {
        vec!["h264".to_string(), "hevc".to_string()]
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        vec!["hevc".to_string(), "h264".to_string()]
    }
}

/// [`preferred_codecs`], with HEVC moved first when `hevc_in_hardware`.
#[must_use]
pub fn codecs_for(hevc_in_hardware: bool) -> Vec<String> {
    let mut codecs = preferred_codecs();
    if hevc_in_hardware {
        codecs.sort_by_key(|codec| codec != "hevc");
    }
    codecs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_preferred_codecs_are_negotiable_and_ordered() {
        let codecs = preferred_codecs();
        assert_eq!(codecs.len(), 2, "both codecs must be offered as a fallback");
        for codec in &codecs {
            assert!(
                codec == "h264" || codec == "hevc",
                "offered codec must be one the host can encode: {codec}"
            );
        }
        if cfg!(target_os = "windows") {
            assert_eq!(
                codecs[0], "h264",
                "Windows must lead with the codec that always has a decoder present"
            );
        }
        if cfg!(target_os = "linux") {
            assert_eq!(
                codecs[0], "h264",
                "Linux must lead with the codec that is cheapest to decode in software"
            );
        }
    }

    #[test]
    fn test_hevc_leads_only_when_it_decodes_in_hardware() {
        assert_eq!(codecs_for(true), vec!["hevc", "h264"]);
        assert_eq!(codecs_for(false), preferred_codecs());
        assert_eq!(codecs_for(false).len(), 2);
    }
}
