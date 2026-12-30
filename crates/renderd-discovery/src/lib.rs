//! mDNS service discovery interface and implementations for Renderd.

#![allow(unsafe_code)]

pub mod error;
#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod macos;
pub mod manual;
pub mod record;
pub mod traits;
mod txt;
#[cfg(target_os = "windows")]
pub mod windows;

pub use error::DiscoveryError;
#[cfg(target_os = "linux")]
pub use linux::{MdnsAdvertiser, MdnsBrowser};
#[cfg(target_os = "macos")]
pub use macos::{BonjourAdvertiser, BonjourBrowser};
pub use manual::ManualBrowser;
pub use record::{
    address_score, is_link_local_v6, select_best_address, DiscoveryEvent, ServiceRecord,
};
pub use traits::{Advertiser, Browser};
#[cfg(target_os = "windows")]
pub use windows::{WinDnsAdvertiser, WinDnsBrowser};
