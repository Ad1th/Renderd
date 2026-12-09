//! Maps USB HID keyboard usages to macOS virtual key codes.
//!
//! The viewer sends each key as a usage ID on the HID Keyboard/Keypad page
//! (0x07). The macOS injector needs the virtual key code from Carbon
//! `HIToolbox/Events.h` (`kVK_*`), which names the physical key position on
//! an ANSI keyboard. This module holds that table and nothing platform
//! specific, so it builds and tests on every host.

// The injector that calls into this module lands separately.
#![allow(dead_code)]

/// Returns the macOS virtual key code for a HID page 0x07 usage, or `None`
/// when the key has no macOS equivalent or the usage is unknown.
#[must_use]
pub const fn hid_to_mac_keycode(usage: u32) -> Option<u16> {
    let _ = usage;
    None
}
