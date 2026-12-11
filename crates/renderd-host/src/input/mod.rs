//! Remote input: replays the viewer's mouse and keyboard on the host.
//!
//! The viewer sends `InputEvent`s on the control stream once the host has set
//! `SessionConfig.input_enabled`. Everything here except the platform
//! injector is pure, so the rules for clicks, drags, scrolling and held keys
//! are tested on any machine.

// Used by the Linux injector; tested everywhere.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub mod evdev_keymap;
pub mod geometry;
// The key table offers more than the controller uses.
#[allow(dead_code)]
pub mod keymap;
#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
mod macos;
pub mod state;
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
mod win_input;
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
mod win_scancode;
#[cfg(target_os = "windows")]
mod windows;
pub mod worker;

pub use geometry::{DisplayBounds, Point};
pub use state::Button;

/// Posts synthetic input events to the host's window system.
///
/// `flags` is the `CGEventFlags` bit set of the modifiers held, sent with
/// every event so a click with Command held is a Command-click. The Linux
/// and Windows injectors ignore it: the desktop tracks modifiers from the key presses.
pub trait InputInjector {
    /// Where the captured display sits now, or `None` if it is gone.
    ///
    /// Asked before each pointer event, so the pointer follows the display
    /// when the user rearranges displays during a session.
    fn bounds(&self) -> Option<DisplayBounds>;

    /// Moves the pointer to `p`. With `dragging` set, that button is held and
    /// the move is a drag.
    fn move_to(&mut self, p: Point, dragging: Option<Button>, flags: u64);

    /// Presses or releases `b` at `p`. `click_count` is 1 for a single
    /// click, 2 for the second click of a double click, and so on; a release
    /// repeats the count of its press.
    fn button(&mut self, b: Button, down: bool, p: Point, click_count: i64, flags: u64);

    /// Scrolls by (`dx`, `dy`): lines, or with `precise`, points. Positive
    /// `dy` moves the content down (wheel turned away from the user) and
    /// positive `dx` moves it right, as in the protocol.
    fn scroll(&mut self, dx: f32, dy: f32, precise: bool, flags: u64);

    /// Presses or releases the key with host key code `keycode`: a macOS
    /// virtual key code, an evdev key code on Linux, or a Windows scan code (see
    /// [`platform_keymap`]).
    ///
    /// `repeat` marks a press of a key that is already down: the viewer's
    /// auto-repeat, posted as another key down flagged as a repeat. It is
    /// always `false` for a release.
    fn key(&mut self, keycode: u16, down: bool, repeat: bool, flags: u64);
}

impl<T: InputInjector + ?Sized> InputInjector for Box<T> {
    fn bounds(&self) -> Option<DisplayBounds> {
        (**self).bounds()
    }
    fn move_to(&mut self, p: Point, dragging: Option<Button>, flags: u64) {
        (**self).move_to(p, dragging, flags);
    }
    fn button(&mut self, b: Button, down: bool, p: Point, click_count: i64, flags: u64) {
        (**self).button(b, down, p, click_count, flags);
    }
    fn scroll(&mut self, dx: f32, dy: f32, precise: bool, flags: u64) {
        (**self).scroll(dx, dy, precise, flags);
    }
    fn key(&mut self, keycode: u16, down: bool, repeat: bool, flags: u64) {
        (**self).key(keycode, down, repeat, flags);
    }
}

/// Why remote input cannot work on this host.
#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
const UNSUPPORTED: &str = "remote input is only supported on a macOS, Linux or Windows host";

/// Checks that this host may post input events, without making an injector.
#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
pub fn check_permission() -> Result<(), String> {
    Err(UNSUPPORTED.to_string())
}

/// The injector that replays input on display `display_id` (0 for the main
/// display) of this host.
#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
pub fn platform_injector(_display_id: u32) -> Result<Box<dyn InputInjector + Send>, String> {
    Err(UNSUPPORTED.to_string())
}

/// Windows accepts synthetic input on the current desktop.
#[cfg(target_os = "windows")]
#[expect(clippy::unnecessary_wraps, reason = "same signature on every platform")]
pub const fn check_permission() -> Result<(), String> {
    Ok(())
}

/// Replays input on display `display_id` (0 for the main display).
#[cfg(target_os = "windows")]
#[expect(clippy::unnecessary_wraps, reason = "same signature on every platform")]
pub fn platform_injector(display_id: u32) -> Result<Box<dyn InputInjector + Send>, String> {
    Ok(Box::new(windows::WindowsInjector::new(display_id)))
}

/// Checks that this host may post input events, without making an injector.
///
/// On Linux that is the desktop's Remote Desktop portal: before the screen
/// is shared, whether the desktop offers one with keyboard and pointer
/// control; once it is, whether the user granted them in its dialog.
#[cfg(target_os = "linux")]
pub fn check_permission() -> Result<(), String> {
    linux::check_permission()
}

/// The injector that replays input on the screen the portal shares.
///
/// The desktop's sharing dialog picked that screen, so `display_id` is not
/// used.
#[cfg(target_os = "linux")]
pub fn platform_injector(_display_id: u32) -> Result<Box<dyn InputInjector + Send>, String> {
    Ok(Box::new(linux::injector()?))
}

/// Checks that this host may post input events, without making an injector.
///
/// On macOS that is the Accessibility permission; asking also shows the
/// system prompt once if the user has not decided yet.
#[cfg(target_os = "macos")]
pub fn check_permission() -> Result<(), String> {
    if macos::accessibility_trusted() {
        Ok(())
    } else {
        Err(macos::ACCESSIBILITY_HELP.to_string())
    }
}

/// The injector that replays input on display `display_id` (0 for the main
/// display) of this host.
#[cfg(target_os = "macos")]
pub fn platform_injector(display_id: u32) -> Result<Box<dyn InputInjector + Send>, String> {
    check_permission()?;
    Ok(Box::new(macos::MacInjector::new(display_id)?))
}

/// The table from HID usage to this host's key code, for
/// [`state::InputController::with_keymap`]: evdev key codes on Linux,
/// Windows set-1 scan codes on Windows, and macOS virtual key codes elsewhere.
#[must_use]
pub fn platform_keymap() -> fn(u32) -> Option<u16> {
    #[cfg(target_os = "linux")]
    {
        evdev_keymap::hid_to_evdev_keycode
    }
    #[cfg(target_os = "windows")]
    {
        win_scancode::hid_to_scancode
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        keymap::hid_to_mac_keycode
    }
}

#[cfg(test)]
mod tests {
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    #[test]
    fn test_input_is_refused_on_unsupported_hosts() {
        assert_eq!(
            super::check_permission(),
            Err("remote input is only supported on a macOS, Linux or Windows host".to_string())
        );
        assert!(super::platform_injector(0).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn test_linux_needs_an_open_portal_session_to_inject() {
        // No capture has opened a Remote Desktop session in the tests, so
        // there is nothing to post input through.
        assert!(super::platform_injector(0).is_err());
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn test_windows_input_is_available() {
        assert!(super::check_permission().is_ok());
        assert!(super::platform_injector(0).is_ok());
        assert_eq!(super::platform_keymap()(0xe4), Some(0xe01d));
    }

    #[test]
    fn test_keymap_follows_the_platform() {
        let keymap = super::platform_keymap();
        // HID usage 0x04 is A: evdev KEY_A is 30, macOS kVK_ANSI_A is 0.
        let expected = if cfg!(any(target_os = "linux", target_os = "windows")) {
            30
        } else {
            0
        };
        assert_eq!(keymap(0x04), Some(expected));
    }
}
