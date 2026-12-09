//! Keys and mouse buttons the viewer has told the host are down.
//!
//! The host injects exactly what it is sent, so a lost release leaves a key
//! stuck on the Mac. Tracking what was sent lets the viewer drop repeats and
//! stray releases, and know when a `ReleaseAll` is needed.

use std::collections::BTreeSet;

use renderd_proto::generated::renderd::MouseButton;

/// The HID usages and mouse buttons currently down on the host.
#[derive(Debug, Default, Clone)]
pub struct HeldInputs {
    keys: BTreeSet<u32>,
    buttons: BTreeSet<MouseButton>,
}

impl HeldInputs {
    /// Creates an empty set.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Records a key press. Returns `true` when the press should be sent:
    /// `false` for a key already down, such as an OS auto-repeat, because the
    /// host repeats held keys itself.
    pub fn press_key(&mut self, usage: u32) -> bool {
        self.keys.insert(usage)
    }

    /// Records a key release. Returns `true` when the release should be sent:
    /// `false` for a key never pressed, for example one held down before the
    /// window gained focus.
    pub fn release_key(&mut self, usage: u32) -> bool {
        self.keys.remove(&usage)
    }

    /// Records a mouse button press. Returns `true` when it should be sent.
    pub fn press_button(&mut self, button: MouseButton) -> bool {
        self.buttons.insert(button)
    }

    /// Records a mouse button release. Returns `true` when it should be
    /// sent: `false` for a button never pressed, such as the release of the
    /// click that focused the window.
    pub fn release_button(&mut self, button: MouseButton) -> bool {
        self.buttons.remove(&button)
    }

    /// True when nothing is down, so no `ReleaseAll` is needed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty() && self.buttons.is_empty()
    }

    /// Forgets every held key and button. Call it after sending
    /// `ReleaseAll`, for example when the window loses focus, or when the
    /// session ends and the host has released everything itself.
    pub fn clear(&mut self) {
        self.keys.clear();
        self.buttons.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_key_press_then_release_is_sent_once_each() {
        let mut held = HeldInputs::new();
        assert!(held.press_key(0x04));
        assert!(held.release_key(0x04));
        assert!(!held.release_key(0x04));
    }

    #[test]
    fn test_key_repeat_is_not_sent() {
        let mut held = HeldInputs::new();
        assert!(held.press_key(0xE1));
        assert!(!held.press_key(0xE1));
        assert!(held.release_key(0xE1));
    }

    #[test]
    fn test_release_of_a_key_never_pressed_is_dropped() {
        let mut held = HeldInputs::new();
        assert!(!held.release_key(0x29));
        assert!(held.press_key(0x04));
        assert!(!held.release_key(0x05));
        assert!(held.release_key(0x04));
    }

    #[test]
    fn test_buttons_are_tracked_apart_from_keys() {
        let mut held = HeldInputs::new();
        assert!(held.press_button(MouseButton::Left));
        assert!(!held.press_button(MouseButton::Left));
        assert!(held.press_button(MouseButton::Right));
        assert!(!held.release_button(MouseButton::Middle));
        assert!(held.release_button(MouseButton::Left));
        assert!(!held.release_button(MouseButton::Left));
        assert!(held.release_button(MouseButton::Right));
    }

    #[test]
    fn test_release_of_the_focus_click_is_dropped() {
        let mut held = HeldInputs::new();
        assert!(!held.release_button(MouseButton::Left));
        assert!(!held.release_button(MouseButton::Back));
        assert!(!held.release_button(MouseButton::Forward));
    }

    #[test]
    fn test_is_empty_and_clear() {
        let mut held = HeldInputs::new();
        assert!(held.is_empty());
        held.press_key(0xE3);
        assert!(!held.is_empty());
        held.press_button(MouseButton::Left);
        held.release_key(0xE3);
        assert!(!held.is_empty());
        held.clear();
        assert!(held.is_empty());
        // After a clear, the releases that follow are stray and dropped.
        assert!(!held.release_button(MouseButton::Left));
        assert!(!held.release_key(0xE3));
        assert!(held.press_key(0xE3));
    }
}
