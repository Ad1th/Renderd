//! `ScreenCaptureKit` macOS capture FFI wrapper for Renderd.
//!
//! This crate provides safe Rust bindings to Apple's `ScreenCaptureKit` framework,
//! enabling high-performance GPU-resident screen capture via `SCStream`.

#![cfg_attr(not(target_os = "macos"), allow(unused))]

pub mod error;
pub mod interval;

#[cfg(target_os = "macos")]
pub mod audio;

#[cfg(target_os = "macos")]
pub mod displays;

#[cfg(target_os = "macos")]
pub mod filter;

#[cfg(target_os = "macos")]
pub mod permission;

#[cfg(target_os = "macos")]
pub mod stream;

#[cfg(target_os = "macos")]
pub mod virtual_display;

pub use error::ScError;
pub use interval::FrameInterval;

#[cfg(target_os = "macos")]
pub use audio::AudioStream;

#[cfg(target_os = "macos")]
pub use displays::{active_displays, main_display_id, ActiveDisplay};

#[cfg(target_os = "macos")]
pub use filter::ContentFilter;

#[cfg(target_os = "macos")]
pub use permission::{PermissionStatus, ScreenRecordingPermission};

#[cfg(target_os = "macos")]
pub use stream::{CaptureFrame, FrameCallback, ScreenStream};

#[cfg(target_os = "macos")]
pub use virtual_display::{VirtualDisplay, VirtualDisplayConfig, VirtualDisplayError};
