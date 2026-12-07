//! Keys and mouse buttons the viewer has told the host are down.
//!
//! The host injects exactly what it is sent, so a lost release leaves a key
//! stuck on the Mac. Tracking what was sent lets the viewer drop repeats and
//! stray releases, and know when a `ReleaseAll` is needed.

use std::collections::BTreeSet;

/// The HID usages and mouse buttons currently down on the host.
#[derive(Debug, Default, Clone)]
pub struct HeldInputs {
    keys: BTreeSet<u32>,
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
}
