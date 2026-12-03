//! Platform credential storage interface for Renderd.

#![allow(unsafe_code)]

pub mod entry;
pub mod error;
#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod macos;
pub mod mock;
pub mod store;
#[cfg(target_os = "windows")]
pub mod windows;

pub use entry::PairingEntry;
pub use error::KeychainError;
#[cfg(target_os = "linux")]
pub use linux::LinuxKeychain;
#[cfg(target_os = "macos")]
pub use macos::MacosKeychain;
pub use mock::MockKeychain;
pub use store::KeychainStore;
#[cfg(target_os = "windows")]
pub use windows::WindowsCredentialManager;

/// The credential store for this platform, or `None` where Renderd has no
/// persistent one yet.
#[must_use]
pub fn platform_store() -> Option<std::sync::Arc<dyn KeychainStore>> {
    #[cfg(target_os = "macos")]
    {
        Some(std::sync::Arc::new(MacosKeychain::new()))
    }
    #[cfg(target_os = "windows")]
    {
        Some(std::sync::Arc::new(WindowsCredentialManager::new()))
    }
    #[cfg(target_os = "linux")]
    {
        Some(std::sync::Arc::new(LinuxKeychain::new()))
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        None
    }
}
