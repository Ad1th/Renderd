//! Linux credential storage: the freedesktop Secret Service, or a private file as a fallback.

#![cfg(target_os = "linux")]

pub mod file;
pub mod secret;
