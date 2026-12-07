//! Keys and mouse buttons the viewer has told the host are down.
//!
//! The host injects exactly what it is sent, so a lost release leaves a key
//! stuck on the Mac. Tracking what was sent lets the viewer drop stray
//! releases, send auto-repeat only for keys the host has down, and know when
//! a `ReleaseAll` is needed.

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

    /// Records a key press. Returns `true` when the key was up and is now
    /// down, `false` when it was already down. An OS auto-repeat of a held
    /// key is still sent by the caller (see [`is_key_down`](Self::is_key_down)):
    /// macOS does not repeat keys posted with `CGEventPost`, so the viewer's
    /// own repeats are what make a held key repeat on the host.
    pub fn press_key(&mut self, usage: u32) -> bool {
        self.keys.insert(usage)
    }

    /// Whether the host has `usage` down.
    #[must_use]
    pub fn is_key_down(&self, usage: u32) -> bool {
        self.keys.contains(&usage)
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
    fn test_second_press_is_not_new_and_key_stays_down() {
        let mut held = HeldInputs::new();
        assert!(!held.is_key_down(0xE1));
        assert!(held.press_key(0xE1));
        assert!(!held.press_key(0xE1));
        assert!(held.is_key_down(0xE1));
        assert!(held.release_key(0xE1));
        assert!(!held.is_key_down(0xE1));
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
