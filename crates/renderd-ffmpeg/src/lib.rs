//! FFmpeg video decode and encode for the Linux viewer and host.
//!
//! macOS and Windows have a video engine API built into the OS
//! (`VideoToolbox`, Media Foundation). Linux does not: hardware video goes
//! through VA-API or NVENC depending on the GPU, and software encode and
//! decode need a codec library anyway. FFmpeg's `libavcodec` covers all of
//! those behind one API, so this crate wraps the few parts of it Renderd
//! needs in safe types.
//!
//! Everything here is Linux-only. On other platforms the crate compiles to
//! an empty library so the workspace still builds everywhere.
//!
//! # Linking
//!
//! By default the system's FFmpeg (libavcodec, libswscale, libavutil) is
//! found with pkg-config and linked dynamically, which needs its
//! development packages and libclang to build. Release builds enable the
//! `static` feature instead (`static-ffmpeg` on the viewer and host) and set
//! `FFMPEG_DIR` to a prefix made by `tools/ffmpeg-linux/build.sh`: a
//! minimal LGPL build linked into the binary, which then needs only glibc,
//! libva, libva-drm and libdrm at run time.
//!
//! # Hardware
//!
//! VA-API (Intel, AMD) is used through a DRM render node, the first that
//! opens unless [`VAAPI_DEVICE_ENV`] names one. NVENC (NVIDIA) is loaded
//! from the driver at run time. Either falls back to software when it is
//! missing or fails.

#![allow(unsafe_code)]
// FFmpeg, VA-API and NVENC are product names, not identifiers; wrapping every
// mention in backticks would make the prose harder to read.
#![allow(clippy::doc_markdown)]

#[cfg(target_os = "linux")]
pub mod annexb;
#[cfg(target_os = "linux")]
mod codec;
#[cfg(target_os = "linux")]
mod decode;
#[cfg(target_os = "linux")]
mod encode;
#[cfg(target_os = "linux")]
mod error;
#[cfg(target_os = "linux")]
mod hw;
#[cfg(target_os = "linux")]
mod input;
#[cfg(target_os = "linux")]
mod log;
#[cfg(target_os = "linux")]
pub mod nv12;
#[cfg(target_os = "linux")]
mod raw;
#[cfg(target_os = "linux")]
mod scale;

#[cfg(target_os = "linux")]
pub use codec::Codec;
#[cfg(target_os = "linux")]
pub use decode::{hevc_decodes_in_hardware, Decoder, Picture};
#[cfg(target_os = "linux")]
pub use encode::{encodable_codecs, BitrateChange, EncodedPacket, Encoder, EncoderConfig};
#[cfg(target_os = "linux")]
pub use error::Error;
#[cfg(target_os = "linux")]
pub use hw::{VaapiDevice, VAAPI_DEVICE_ENV};
#[cfg(target_os = "linux")]
pub use input::{Input, InputFormat};
#[cfg(target_os = "linux")]
pub use log::route_logs_to_tracing;
