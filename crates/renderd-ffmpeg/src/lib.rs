//! FFmpeg video decode and encode for the Linux viewer and host.
//!
//! macOS and Windows have a video engine API built into the OS
//! (`VideoToolbox`, Media Foundation). Linux does not: hardware video goes
//! through VA-API or NVENC depending on the GPU, and software encode and
//! decode need a codec library anyway. FFmpeg's `libavcodec` covers all of
//! those behind one API, so this crate wraps the few parts of it Renderd
//! needs in safe types.
//!
//! Decoding is Linux-only. Encoding also runs on Windows, for the Windows
//! host, where FFmpeg reaches the GPU's encoder (NVENC, AMF, Quick Sync).
//! Without one, Windows' own H.264 encoder is used directly. On macOS the
//! crate compiles to an empty library so the workspace still builds
//! everywhere.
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
//! On Windows `FFMPEG_DIR` points at an LGPL shared build (headers, import
//! libraries and DLLs), and the DLLs ship beside `renderd-host.exe`.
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
// The Windows build only encodes; helpers that serve decoding go unused there.
#![cfg_attr(target_os = "windows", allow(dead_code))]

#[cfg(any(target_os = "linux", target_os = "windows"))]
pub mod annexb;
#[cfg(any(target_os = "linux", target_os = "windows"))]
mod codec;
#[cfg(target_os = "linux")]
mod decode;
#[cfg(any(target_os = "linux", target_os = "windows"))]
mod encode;
#[cfg(any(target_os = "linux", target_os = "windows"))]
mod error;
#[cfg(target_os = "linux")]
mod hw;
#[cfg(any(target_os = "linux", target_os = "windows"))]
mod input;
#[cfg(any(target_os = "linux", target_os = "windows"))]
mod log;
#[cfg(target_os = "windows")]
mod mf;
#[cfg(any(target_os = "linux", target_os = "windows"))]
pub mod nv12;
#[cfg(any(target_os = "linux", target_os = "windows"))]
mod raw;
#[cfg(any(target_os = "linux", target_os = "windows"))]
mod scale;

#[cfg(any(target_os = "linux", target_os = "windows"))]
pub use codec::Codec;
#[cfg(target_os = "linux")]
pub use decode::{hevc_decodes_in_hardware, Decoder, Picture};
#[cfg(any(target_os = "linux", target_os = "windows"))]
pub use encode::{encodable_codecs, BitrateChange, EncodedPacket, Encoder, EncoderConfig};
#[cfg(any(target_os = "linux", target_os = "windows"))]
pub use error::Error;
#[cfg(target_os = "linux")]
pub use hw::{VaapiDevice, VAAPI_DEVICE_ENV};
#[cfg(any(target_os = "linux", target_os = "windows"))]
pub use input::{Input, InputFormat};
#[cfg(any(target_os = "linux", target_os = "windows"))]
pub use log::route_logs_to_tracing;
