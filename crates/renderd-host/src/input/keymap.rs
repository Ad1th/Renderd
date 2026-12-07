//! Maps USB HID keyboard usages to macOS virtual key codes.
//!
//! The viewer sends each key as a usage ID on the HID Keyboard/Keypad page
//! (0x07). The macOS injector needs the virtual key code from Carbon
//! `HIToolbox/Events.h` (`kVK_*`), which names the physical key position on
//! an ANSI keyboard. This module holds that table and nothing platform
//! specific, so it builds and tests on every host.

// Virtual key codes from Carbon HIToolbox/Events.h. The ANSI names give the
// key position on a US layout; the active input source picks the character.

const KVK_ANSI_A: u16 = 0x00;
const KVK_ANSI_S: u16 = 0x01;
const KVK_ANSI_D: u16 = 0x02;
const KVK_ANSI_F: u16 = 0x03;
const KVK_ANSI_H: u16 = 0x04;
const KVK_ANSI_G: u16 = 0x05;
const KVK_ANSI_Z: u16 = 0x06;
const KVK_ANSI_X: u16 = 0x07;
const KVK_ANSI_C: u16 = 0x08;
const KVK_ANSI_V: u16 = 0x09;
const KVK_ANSI_B: u16 = 0x0B;
const KVK_ANSI_Q: u16 = 0x0C;
const KVK_ANSI_W: u16 = 0x0D;
const KVK_ANSI_E: u16 = 0x0E;
const KVK_ANSI_R: u16 = 0x0F;
const KVK_ANSI_Y: u16 = 0x10;
const KVK_ANSI_T: u16 = 0x11;
const KVK_ANSI_O: u16 = 0x1F;
const KVK_ANSI_U: u16 = 0x20;
const KVK_ANSI_I: u16 = 0x22;
const KVK_ANSI_P: u16 = 0x23;
const KVK_ANSI_L: u16 = 0x25;
const KVK_ANSI_J: u16 = 0x26;
const KVK_ANSI_K: u16 = 0x28;
const KVK_ANSI_N: u16 = 0x2D;
const KVK_ANSI_M: u16 = 0x2E;
const KVK_ANSI_1: u16 = 0x12;
const KVK_ANSI_2: u16 = 0x13;
const KVK_ANSI_3: u16 = 0x14;
const KVK_ANSI_4: u16 = 0x15;
const KVK_ANSI_6: u16 = 0x16;
const KVK_ANSI_5: u16 = 0x17;
const KVK_ANSI_9: u16 = 0x19;
const KVK_ANSI_7: u16 = 0x1A;
const KVK_ANSI_8: u16 = 0x1C;
const KVK_ANSI_0: u16 = 0x1D;
const KVK_RETURN: u16 = 0x24;
const KVK_TAB: u16 = 0x30;
const KVK_SPACE: u16 = 0x31;
/// Backspace. Events.h calls it Delete; forward delete is separate.
const KVK_DELETE: u16 = 0x33;
const KVK_ESCAPE: u16 = 0x35;
const KVK_ANSI_EQUAL: u16 = 0x18;
const KVK_ANSI_MINUS: u16 = 0x1B;
const KVK_ANSI_RIGHT_BRACKET: u16 = 0x1E;
const KVK_ANSI_LEFT_BRACKET: u16 = 0x21;
const KVK_ANSI_QUOTE: u16 = 0x27;
const KVK_ANSI_SEMICOLON: u16 = 0x29;
const KVK_ANSI_BACKSLASH: u16 = 0x2A;
const KVK_ANSI_COMMA: u16 = 0x2B;
const KVK_ANSI_SLASH: u16 = 0x2C;
const KVK_ANSI_PERIOD: u16 = 0x2F;
const KVK_ANSI_GRAVE: u16 = 0x32;
/// The extra key left of Z on ISO keyboards.
const KVK_ISO_SECTION: u16 = 0x0A;
const KVK_CAPS_LOCK: u16 = 0x39;
const KVK_F5: u16 = 0x60;
const KVK_F6: u16 = 0x61;
const KVK_F7: u16 = 0x62;
const KVK_F3: u16 = 0x63;
const KVK_F8: u16 = 0x64;
const KVK_F9: u16 = 0x65;
const KVK_F11: u16 = 0x67;
const KVK_F10: u16 = 0x6D;
const KVK_F12: u16 = 0x6F;
const KVK_F4: u16 = 0x76;
const KVK_F2: u16 = 0x78;
const KVK_F1: u16 = 0x7A;
const KVK_F17: u16 = 0x40;
const KVK_F18: u16 = 0x4F;
const KVK_F19: u16 = 0x50;
const KVK_F20: u16 = 0x5A;
const KVK_F13: u16 = 0x69;
const KVK_F16: u16 = 0x6A;
const KVK_F14: u16 = 0x6B;
const KVK_F15: u16 = 0x71;
/// Help sits where PC keyboards have Insert.
const KVK_HELP: u16 = 0x72;
const KVK_HOME: u16 = 0x73;
const KVK_PAGE_UP: u16 = 0x74;
const KVK_FORWARD_DELETE: u16 = 0x75;
const KVK_END: u16 = 0x77;
const KVK_PAGE_DOWN: u16 = 0x79;
const KVK_LEFT_ARROW: u16 = 0x7B;
const KVK_RIGHT_ARROW: u16 = 0x7C;
const KVK_DOWN_ARROW: u16 = 0x7D;
const KVK_UP_ARROW: u16 = 0x7E;
const KVK_ANSI_KEYPAD_DECIMAL: u16 = 0x41;
const KVK_ANSI_KEYPAD_MULTIPLY: u16 = 0x43;
const KVK_ANSI_KEYPAD_PLUS: u16 = 0x45;
/// Clear sits where PC keypads have Num Lock.
const KVK_ANSI_KEYPAD_CLEAR: u16 = 0x47;
const KVK_ANSI_KEYPAD_DIVIDE: u16 = 0x4B;
const KVK_ANSI_KEYPAD_ENTER: u16 = 0x4C;
const KVK_ANSI_KEYPAD_MINUS: u16 = 0x4E;
const KVK_ANSI_KEYPAD_EQUALS: u16 = 0x51;
const KVK_ANSI_KEYPAD_0: u16 = 0x52;
const KVK_ANSI_KEYPAD_1: u16 = 0x53;
const KVK_ANSI_KEYPAD_2: u16 = 0x54;
const KVK_ANSI_KEYPAD_3: u16 = 0x55;
const KVK_ANSI_KEYPAD_4: u16 = 0x56;
const KVK_ANSI_KEYPAD_5: u16 = 0x57;
const KVK_ANSI_KEYPAD_6: u16 = 0x58;
const KVK_ANSI_KEYPAD_7: u16 = 0x59;
const KVK_ANSI_KEYPAD_8: u16 = 0x5B;
const KVK_ANSI_KEYPAD_9: u16 = 0x5C;
const KVK_VOLUME_UP: u16 = 0x48;
const KVK_VOLUME_DOWN: u16 = 0x49;
const KVK_MUTE: u16 = 0x4A;
const KVK_JIS_YEN: u16 = 0x5D;
const KVK_JIS_UNDERSCORE: u16 = 0x5E;
const KVK_JIS_EISU: u16 = 0x66;
const KVK_JIS_KANA: u16 = 0x68;
const KVK_RIGHT_COMMAND: u16 = 0x36;
const KVK_COMMAND: u16 = 0x37;
const KVK_SHIFT: u16 = 0x38;
const KVK_OPTION: u16 = 0x3A;
const KVK_CONTROL: u16 = 0x3B;
const KVK_RIGHT_SHIFT: u16 = 0x3C;
const KVK_RIGHT_OPTION: u16 = 0x3D;
const KVK_RIGHT_CONTROL: u16 = 0x3E;

/// Returns the macOS virtual key code for a HID page 0x07 usage, or `None`
/// when the key has no macOS equivalent or the usage is unknown.
#[must_use]
#[allow(clippy::too_many_lines)] // one arm per key reads best as a table
pub const fn hid_to_mac_keycode(usage: u32) -> Option<u16> {
    let code = match usage {
        // Letters: HID 0x04 (A) to 0x1D (Z).
        0x04 => KVK_ANSI_A,
        0x05 => KVK_ANSI_B,
        0x06 => KVK_ANSI_C,
        0x07 => KVK_ANSI_D,
        0x08 => KVK_ANSI_E,
        0x09 => KVK_ANSI_F,
        0x0A => KVK_ANSI_G,
        0x0B => KVK_ANSI_H,
        0x0C => KVK_ANSI_I,
        0x0D => KVK_ANSI_J,
        0x0E => KVK_ANSI_K,
        0x0F => KVK_ANSI_L,
        0x10 => KVK_ANSI_M,
        0x11 => KVK_ANSI_N,
        0x12 => KVK_ANSI_O,
        0x13 => KVK_ANSI_P,
        0x14 => KVK_ANSI_Q,
        0x15 => KVK_ANSI_R,
        0x16 => KVK_ANSI_S,
        0x17 => KVK_ANSI_T,
        0x18 => KVK_ANSI_U,
        0x19 => KVK_ANSI_V,
        0x1A => KVK_ANSI_W,
        0x1B => KVK_ANSI_X,
        0x1C => KVK_ANSI_Y,
        0x1D => KVK_ANSI_Z,
        // Digits on the main row: HID 0x1E (1) to 0x27 (0).
        0x1E => KVK_ANSI_1,
        0x1F => KVK_ANSI_2,
        0x20 => KVK_ANSI_3,
        0x21 => KVK_ANSI_4,
        0x22 => KVK_ANSI_5,
        0x23 => KVK_ANSI_6,
        0x24 => KVK_ANSI_7,
        0x25 => KVK_ANSI_8,
        0x26 => KVK_ANSI_9,
        0x27 => KVK_ANSI_0,
        // Editing keys.
        0x28 => KVK_RETURN,
        0x29 => KVK_ESCAPE,
        0x2A => KVK_DELETE,
        0x2B => KVK_TAB,
        0x2C => KVK_SPACE,
        // Punctuation, by US position.
        0x2D => KVK_ANSI_MINUS,
        0x2E => KVK_ANSI_EQUAL,
        0x2F => KVK_ANSI_LEFT_BRACKET,
        0x30 => KVK_ANSI_RIGHT_BRACKET,
        0x33 => KVK_ANSI_SEMICOLON,
        0x34 => KVK_ANSI_QUOTE,
        0x35 => KVK_ANSI_GRAVE,
        0x36 => KVK_ANSI_COMMA,
        0x37 => KVK_ANSI_PERIOD,
        0x38 => KVK_ANSI_SLASH,
        // Backslash (0x31) and Non-US # (0x32). The ISO # key sits where
        // ANSI has backslash, next to Enter, and Apple keyboards report it
        // as the backslash key too.
        0x31 | 0x32 => KVK_ANSI_BACKSLASH,
        // Non-US backslash, left of Z on ISO keyboards.
        0x64 => KVK_ISO_SECTION,
        0x39 => KVK_CAPS_LOCK,
        // Function keys F1 to F12: HID 0x3A to 0x45.
        0x3A => KVK_F1,
        0x3B => KVK_F2,
        0x3C => KVK_F3,
        0x3D => KVK_F4,
        0x3E => KVK_F5,
        0x3F => KVK_F6,
        0x40 => KVK_F7,
        0x41 => KVK_F8,
        0x42 => KVK_F9,
        0x43 => KVK_F10,
        0x44 => KVK_F11,
        0x45 => KVK_F12,
        // F13 to F20: HID 0x68 to 0x6F. Macs have no Print Screen, Scroll
        // Lock or Pause; Apple extended keyboards put F13 to F15 in their
        // place, so those keys share the codes.
        0x46 | 0x68 => KVK_F13,
        0x47 | 0x69 => KVK_F14,
        0x48 | 0x6A => KVK_F15,
        0x6B => KVK_F16,
        0x6C => KVK_F17,
        0x6D => KVK_F18,
        0x6E => KVK_F19,
        0x6F => KVK_F20,
        // Navigation cluster and arrows.
        0x49 => KVK_HELP,
        0x4A => KVK_HOME,
        0x4B => KVK_PAGE_UP,
        0x4C => KVK_FORWARD_DELETE,
        0x4D => KVK_END,
        0x4E => KVK_PAGE_DOWN,
        0x4F => KVK_RIGHT_ARROW,
        0x50 => KVK_LEFT_ARROW,
        0x51 => KVK_DOWN_ARROW,
        0x52 => KVK_UP_ARROW,
        // Keypad.
        0x53 => KVK_ANSI_KEYPAD_CLEAR,
        0x54 => KVK_ANSI_KEYPAD_DIVIDE,
        0x55 => KVK_ANSI_KEYPAD_MULTIPLY,
        0x56 => KVK_ANSI_KEYPAD_MINUS,
        0x57 => KVK_ANSI_KEYPAD_PLUS,
        0x58 => KVK_ANSI_KEYPAD_ENTER,
        0x59 => KVK_ANSI_KEYPAD_1,
        0x5A => KVK_ANSI_KEYPAD_2,
        0x5B => KVK_ANSI_KEYPAD_3,
        0x5C => KVK_ANSI_KEYPAD_4,
        0x5D => KVK_ANSI_KEYPAD_5,
        0x5E => KVK_ANSI_KEYPAD_6,
        0x5F => KVK_ANSI_KEYPAD_7,
        0x60 => KVK_ANSI_KEYPAD_8,
        0x61 => KVK_ANSI_KEYPAD_9,
        0x62 => KVK_ANSI_KEYPAD_0,
        0x63 => KVK_ANSI_KEYPAD_DECIMAL,
        0x67 => KVK_ANSI_KEYPAD_EQUALS,
        // Volume keys on the keyboard page.
        0x7F => KVK_MUTE,
        0x80 => KVK_VOLUME_UP,
        0x81 => KVK_VOLUME_DOWN,
        // Japanese keyboards.
        0x87 => KVK_JIS_UNDERSCORE, // International1 (Ro)
        0x89 => KVK_JIS_YEN,        // International3
        0x90 => KVK_JIS_KANA,       // Lang1
        0x91 => KVK_JIS_EISU,       // Lang2
        // Modifiers. HID GUI is Command and Alt is Option.
        0xE0 => KVK_CONTROL,
        0xE1 => KVK_SHIFT,
        0xE2 => KVK_OPTION,
        0xE3 => KVK_COMMAND,
        0xE4 => KVK_RIGHT_CONTROL,
        0xE5 => KVK_RIGHT_SHIFT,
        0xE6 => KVK_RIGHT_OPTION,
        0xE7 => KVK_RIGHT_COMMAND,
        // MARK: more rows
        _ => return None,
    };
    Some(code)
}

/// A macOS modifier, as far as event flags are concerned. Left and right
/// keys of one kind give the same modifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Modifier {
    Shift,
    Control,
    Option,
    Command,
    CapsLock,
}

impl Modifier {
    /// The `CGEventFlags` bit this modifier sets.
    #[must_use]
    pub const fn flag(self) -> u64 {
        match self {
            Self::Shift => FLAG_SHIFT,
            Self::Control => FLAG_CONTROL,
            Self::Option => FLAG_ALTERNATE,
            Self::Command => FLAG_COMMAND,
            Self::CapsLock => FLAG_ALPHA_SHIFT,
        }
    }
}

/// Returns the modifier a HID page 0x07 usage stands for, or `None` for
/// every other key.
#[must_use]
pub const fn modifier_for_usage(usage: u32) -> Option<Modifier> {
    match usage {
        0x39 => Some(Modifier::CapsLock),
        0xE0 | 0xE4 => Some(Modifier::Control),
        0xE1 | 0xE5 => Some(Modifier::Shift),
        0xE2 | 0xE6 => Some(Modifier::Option),
        0xE3 | 0xE7 => Some(Modifier::Command),
        _ => None,
    }
}

/// `kCGEventFlagMaskAlphaShift`: Caps Lock is on.
pub const FLAG_ALPHA_SHIFT: u64 = 0x0001_0000;
/// `kCGEventFlagMaskShift`.
pub const FLAG_SHIFT: u64 = 0x0002_0000;
/// `kCGEventFlagMaskControl`.
pub const FLAG_CONTROL: u64 = 0x0004_0000;
/// `kCGEventFlagMaskAlternate`: Option.
pub const FLAG_ALTERNATE: u64 = 0x0008_0000;
/// `kCGEventFlagMaskCommand`.
pub const FLAG_COMMAND: u64 = 0x0010_0000;

/// Tracks which modifier keys the viewer holds, to set the flags on each
/// injected event. Left and right keys are tracked apart, so releasing one
/// Shift while the other is held keeps Shift on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ModifierState {
    /// One bit per usage 0xE0 to 0xE7, bit 0 for left Control.
    held: u8,
    /// Caps Lock is a toggle: each press flips it, releases do nothing.
    caps_lock: bool,
}

impl ModifierState {
    /// Records a key press or release. Keys that are not modifiers are
    /// ignored. A Caps Lock press toggles Caps Lock and its release is
    /// ignored.
    ///
    /// This relies on the viewer's contract for Caps Lock: on every viewer
    /// OS it sends one press followed by one release per toggle, never a
    /// press to turn it on and a release to turn it off.
    pub fn update(&mut self, usage: u32, pressed: bool) {
        if usage == 0x39 {
            if pressed {
                self.caps_lock = !self.caps_lock;
            }
            return;
        }
        if !(0xE0..=0xE7).contains(&usage) {
            return;
        }
        let bit = 1_u8 << (usage - 0xE0);
        if pressed {
            self.held |= bit;
        } else {
            self.held &= !bit;
        }
    }

    /// Forgets every held modifier, as on `ReleaseAll`. Caps Lock stays as
    /// it is: it is a lock on the Mac, not a held key, and releasing keys
    /// does not turn it off there.
    pub fn reset(&mut self) {
        self.held = 0;
    }

    /// The `CGEventFlags` bits for the modifiers in effect.
    #[must_use]
    pub const fn flags(self) -> u64 {
        // Bits 0 to 3 are left Control, Shift, Alt, GUI; bits 4 to 7 the
        // same on the right.
        let either = self.held | (self.held >> 4);
        let mut flags = 0;
        if self.caps_lock {
            flags |= FLAG_ALPHA_SHIFT;
        }
        if either & 0b0001 != 0 {
            flags |= FLAG_CONTROL;
        }
        if either & 0b0010 != 0 {
            flags |= FLAG_SHIFT;
        }
        if either & 0b0100 != 0 {
            flags |= FLAG_ALTERNATE;
        }
        if either & 0b1000 != 0 {
            flags |= FLAG_COMMAND;
        }
        flags
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(usage: u32) -> u16 {
        hid_to_mac_keycode(usage).unwrap_or_else(|| panic!("usage {usage:#04x} is not mapped"))
    }

    #[test]
    fn letters_map_to_ansi_positions() {
        let expected = [
            KVK_ANSI_A, KVK_ANSI_B, KVK_ANSI_C, KVK_ANSI_D, KVK_ANSI_E, KVK_ANSI_F, KVK_ANSI_G,
            KVK_ANSI_H, KVK_ANSI_I, KVK_ANSI_J, KVK_ANSI_K, KVK_ANSI_L, KVK_ANSI_M, KVK_ANSI_N,
            KVK_ANSI_O, KVK_ANSI_P, KVK_ANSI_Q, KVK_ANSI_R, KVK_ANSI_S, KVK_ANSI_T, KVK_ANSI_U,
            KVK_ANSI_V, KVK_ANSI_W, KVK_ANSI_X, KVK_ANSI_Y, KVK_ANSI_Z,
        ];
        for (usage, code) in (0x04..=0x1D).zip(expected) {
            assert_eq!(map(usage), code, "usage {usage:#04x}");
        }
    }

    #[test]
    fn letter_codes_match_events_h() {
        // Spot checks against the raw values in Events.h.
        assert_eq!(map(0x04), 0x00); // A
        assert_eq!(map(0x16), 0x01); // S
        assert_eq!(map(0x1A), 0x0D); // W
        assert_eq!(map(0x1D), 0x06); // Z
    }

    #[test]
    fn digit_row_maps_one_to_zero() {
        let expected = [
            KVK_ANSI_1, KVK_ANSI_2, KVK_ANSI_3, KVK_ANSI_4, KVK_ANSI_5, KVK_ANSI_6, KVK_ANSI_7,
            KVK_ANSI_8, KVK_ANSI_9, KVK_ANSI_0,
        ];
        for (usage, code) in (0x1E..=0x27).zip(expected) {
            assert_eq!(map(usage), code, "usage {usage:#04x}");
        }
        // The digit codes are not in order in Events.h; pin the odd ones.
        assert_eq!(map(0x22), 0x17); // 5
        assert_eq!(map(0x23), 0x16); // 6
        assert_eq!(map(0x27), 0x1D); // 0
    }

    #[test]
    fn editing_keys() {
        assert_eq!(map(0x28), KVK_RETURN);
        assert_eq!(map(0x29), KVK_ESCAPE);
        assert_eq!(map(0x2A), KVK_DELETE);
        assert_eq!(map(0x2A), 0x33, "Backspace is kVK_Delete");
        assert_eq!(map(0x2B), KVK_TAB);
        assert_eq!(map(0x2C), KVK_SPACE);
    }

    #[test]
    fn punctuation_keys() {
        let cases = [
            (0x2D, KVK_ANSI_MINUS),
            (0x2E, KVK_ANSI_EQUAL),
            (0x2F, KVK_ANSI_LEFT_BRACKET),
            (0x30, KVK_ANSI_RIGHT_BRACKET),
            (0x31, KVK_ANSI_BACKSLASH),
            (0x33, KVK_ANSI_SEMICOLON),
            (0x34, KVK_ANSI_QUOTE),
            (0x35, KVK_ANSI_GRAVE),
            (0x36, KVK_ANSI_COMMA),
            (0x37, KVK_ANSI_PERIOD),
            (0x38, KVK_ANSI_SLASH),
        ];
        for (usage, code) in cases {
            assert_eq!(map(usage), code, "usage {usage:#04x}");
        }
    }

    #[test]
    fn iso_keys() {
        assert_eq!(map(0x32), KVK_ANSI_BACKSLASH, "Non-US #");
        assert_eq!(map(0x32), map(0x31), "Non-US # shares the backslash key");
        assert_eq!(map(0x64), KVK_ISO_SECTION, "Non-US backslash");
        assert_eq!(map(0x64), 0x0A);
    }

    #[test]
    fn caps_lock_key() {
        assert_eq!(map(0x39), KVK_CAPS_LOCK);
    }

    #[test]
    fn function_keys_f1_to_f12() {
        let expected = [
            KVK_F1, KVK_F2, KVK_F3, KVK_F4, KVK_F5, KVK_F6, KVK_F7, KVK_F8, KVK_F9, KVK_F10,
            KVK_F11, KVK_F12,
        ];
        for (usage, code) in (0x3A..=0x45).zip(expected) {
            assert_eq!(map(usage), code, "usage {usage:#04x}");
        }
        assert_eq!(map(0x3A), 0x7A); // F1
        assert_eq!(map(0x45), 0x6F); // F12
    }

    #[test]
    fn function_keys_f13_to_f20() {
        let expected = [
            KVK_F13, KVK_F14, KVK_F15, KVK_F16, KVK_F17, KVK_F18, KVK_F19, KVK_F20,
        ];
        for (usage, code) in (0x68..=0x6F).zip(expected) {
            assert_eq!(map(usage), code, "usage {usage:#04x}");
        }
    }

    #[test]
    fn print_scroll_pause_use_f13_to_f15() {
        assert_eq!(map(0x46), KVK_F13, "Print Screen");
        assert_eq!(map(0x47), KVK_F14, "Scroll Lock");
        assert_eq!(map(0x48), KVK_F15, "Pause");
    }

    #[test]
    fn f21_to_f24_are_not_mapped() {
        for usage in 0x70..=0x73 {
            assert_eq!(hid_to_mac_keycode(usage), None, "usage {usage:#04x}");
        }
    }

    #[test]
    fn navigation_cluster() {
        assert_eq!(map(0x49), KVK_HELP, "Insert");
        assert_eq!(map(0x4A), KVK_HOME);
        assert_eq!(map(0x4B), KVK_PAGE_UP);
        assert_eq!(map(0x4C), KVK_FORWARD_DELETE, "Delete Forward");
        assert_eq!(map(0x4D), KVK_END);
        assert_eq!(map(0x4E), KVK_PAGE_DOWN);
        assert_ne!(map(0x4C), map(0x2A), "forward delete is not backspace");
    }

    #[test]
    fn arrow_keys() {
        assert_eq!(map(0x4F), KVK_RIGHT_ARROW);
        assert_eq!(map(0x50), KVK_LEFT_ARROW);
        assert_eq!(map(0x51), KVK_DOWN_ARROW);
        assert_eq!(map(0x52), KVK_UP_ARROW);
        assert_eq!(
            [map(0x50), map(0x4F), map(0x51), map(0x52)],
            [0x7B, 0x7C, 0x7D, 0x7E]
        );
    }

    #[test]
    fn keypad_operators() {
        assert_eq!(map(0x53), KVK_ANSI_KEYPAD_CLEAR, "Num Lock");
        assert_eq!(map(0x54), KVK_ANSI_KEYPAD_DIVIDE);
        assert_eq!(map(0x55), KVK_ANSI_KEYPAD_MULTIPLY);
        assert_eq!(map(0x56), KVK_ANSI_KEYPAD_MINUS);
        assert_eq!(map(0x57), KVK_ANSI_KEYPAD_PLUS);
        assert_eq!(map(0x58), KVK_ANSI_KEYPAD_ENTER);
        assert_eq!(map(0x63), KVK_ANSI_KEYPAD_DECIMAL);
        assert_eq!(map(0x67), KVK_ANSI_KEYPAD_EQUALS);
        assert_ne!(map(0x58), map(0x28), "keypad Enter is not Return");
    }

    #[test]
    fn keypad_digits() {
        let expected = [
            KVK_ANSI_KEYPAD_1,
            KVK_ANSI_KEYPAD_2,
            KVK_ANSI_KEYPAD_3,
            KVK_ANSI_KEYPAD_4,
            KVK_ANSI_KEYPAD_5,
            KVK_ANSI_KEYPAD_6,
            KVK_ANSI_KEYPAD_7,
            KVK_ANSI_KEYPAD_8,
            KVK_ANSI_KEYPAD_9,
            KVK_ANSI_KEYPAD_0,
        ];
        for (usage, code) in (0x59..=0x62).zip(expected) {
            assert_eq!(map(usage), code, "usage {usage:#04x}");
        }
        // Events.h skips 0x5A (F20) between keypad 7 and 8.
        assert_eq!(map(0x5F), 0x59); // keypad 7
        assert_eq!(map(0x60), 0x5B); // keypad 8
    }

    #[test]
    fn volume_keys() {
        assert_eq!(map(0x7F), KVK_MUTE);
        assert_eq!(map(0x80), KVK_VOLUME_UP);
        assert_eq!(map(0x81), KVK_VOLUME_DOWN);
    }

    #[test]
    fn application_and_power_keys_are_not_mapped() {
        // macOS has no context menu key, and Power must not reach the host.
        assert_eq!(hid_to_mac_keycode(0x65), None, "Application");
        assert_eq!(hid_to_mac_keycode(0x66), None, "Power");
    }

    #[test]
    fn jis_keys() {
        assert_eq!(map(0x87), KVK_JIS_UNDERSCORE, "International1");
        assert_eq!(map(0x89), KVK_JIS_YEN, "International3");
        assert_eq!(map(0x90), KVK_JIS_KANA, "Lang1");
        assert_eq!(map(0x91), KVK_JIS_EISU, "Lang2");
        for usage in [0x88, 0x8A, 0x8B, 0x8C, 0x92, 0x93] {
            assert_eq!(hid_to_mac_keycode(usage), None, "usage {usage:#04x}");
        }
    }

    #[test]
    fn modifier_keys_keep_left_and_right() {
        let expected = [
            KVK_CONTROL,
            KVK_SHIFT,
            KVK_OPTION,
            KVK_COMMAND,
            KVK_RIGHT_CONTROL,
            KVK_RIGHT_SHIFT,
            KVK_RIGHT_OPTION,
            KVK_RIGHT_COMMAND,
        ];
        for (usage, code) in (0xE0..=0xE7).zip(expected) {
            assert_eq!(map(usage), code, "usage {usage:#04x}");
        }
        assert_eq!(hid_to_mac_keycode(0xE8), None);
    }

    #[test]
    fn unknown_usages_are_not_mapped() {
        // Reserved, error and undefined usages.
        for usage in [
            0x00, 0x01, 0x02, 0x03, 0x74, 0x7E, 0x82, 0xA5, 0xDF, 0xE8, 0xFF,
        ] {
            assert_eq!(hid_to_mac_keycode(usage), None, "usage {usage:#04x}");
        }
    }

    #[test]
    fn out_of_range_usages_are_not_mapped() {
        // A page-7 usage fits in a byte; never truncate a larger value.
        for usage in [0x100, 0x104, 0x1E0, 0x0007_0004, 0xFFFF_FF04, u32::MAX] {
            assert_eq!(hid_to_mac_keycode(usage), None, "usage {usage:#x}");
        }
    }

    #[test]
    fn no_two_keys_share_a_code_unless_intended() {
        // Pairs that map to one Mac key on purpose.
        let shared = [(0x31, 0x32), (0x46, 0x68), (0x47, 0x69), (0x48, 0x6A)];
        let mut seen = std::collections::HashMap::new();
        for usage in 0..=0xFF_u32 {
            let Some(code) = hid_to_mac_keycode(usage) else {
                continue;
            };
            if let Some(first) = seen.insert(code, usage) {
                assert!(
                    shared.contains(&(first, usage)),
                    "usages {first:#04x} and {usage:#04x} both map to {code:#04x}"
                );
            }
        }
        // Every mapped usage is in the table above; this catches a row that
        // was dropped or added by mistake.
        let mapped = (0..=0xFF_u32)
            .filter(|&u| hid_to_mac_keycode(u).is_some())
            .count();
        assert_eq!(mapped, 121);
        assert_eq!(seen.len(), mapped - shared.len());
    }

    #[test]
    fn every_code_is_a_valid_virtual_key() {
        // Virtual key codes are seven bits.
        for usage in 0..=0xFF_u32 {
            if let Some(code) = hid_to_mac_keycode(usage) {
                assert!(code <= 0x7F, "usage {usage:#04x} gives {code:#x}");
            }
        }
    }

    #[test]
    fn modifier_usages() {
        assert_eq!(modifier_for_usage(0xE0), Some(Modifier::Control));
        assert_eq!(modifier_for_usage(0xE1), Some(Modifier::Shift));
        assert_eq!(modifier_for_usage(0xE2), Some(Modifier::Option));
        assert_eq!(modifier_for_usage(0xE3), Some(Modifier::Command));
        assert_eq!(modifier_for_usage(0xE4), Some(Modifier::Control));
        assert_eq!(modifier_for_usage(0xE5), Some(Modifier::Shift));
        assert_eq!(modifier_for_usage(0xE6), Some(Modifier::Option));
        assert_eq!(modifier_for_usage(0xE7), Some(Modifier::Command));
        assert_eq!(modifier_for_usage(0x39), Some(Modifier::CapsLock));
    }

    #[test]
    fn other_usages_are_not_modifiers() {
        for usage in (0..=0xFF_u32).chain([0x1E0, u32::MAX]) {
            if usage == 0x39 || (0xE0..=0xE7).contains(&usage) {
                continue;
            }
            assert_eq!(modifier_for_usage(usage), None, "usage {usage:#x}");
        }
    }

    #[test]
    fn no_modifiers_by_default() {
        assert_eq!(ModifierState::default().flags(), 0);
    }

    #[test]
    fn each_modifier_sets_its_flag() {
        let cases = [
            (0xE0, FLAG_CONTROL),
            (0xE1, FLAG_SHIFT),
            (0xE2, FLAG_ALTERNATE),
            (0xE3, FLAG_COMMAND),
            (0xE4, FLAG_CONTROL),
            (0xE5, FLAG_SHIFT),
            (0xE6, FLAG_ALTERNATE),
            (0xE7, FLAG_COMMAND),
        ];
        for (usage, flag) in cases {
            let mut state = ModifierState::default();
            state.update(usage, true);
            assert_eq!(state.flags(), flag, "usage {usage:#04x}");
            state.update(usage, false);
            assert_eq!(state.flags(), 0, "usage {usage:#04x}");
        }
    }

    #[test]
    fn flag_values_match_cg_event_flags() {
        assert_eq!(FLAG_ALPHA_SHIFT, 1 << 16);
        assert_eq!(FLAG_SHIFT, 1 << 17);
        assert_eq!(FLAG_CONTROL, 1 << 18);
        assert_eq!(FLAG_ALTERNATE, 1 << 19);
        assert_eq!(FLAG_COMMAND, 1 << 20);
    }

    #[test]
    fn releasing_one_side_keeps_the_other() {
        let mut state = ModifierState::default();
        state.update(0xE1, true); // left Shift
        state.update(0xE5, true); // right Shift
        state.update(0xE1, false);
        assert_eq!(state.flags(), FLAG_SHIFT, "right Shift still held");
        state.update(0xE5, false);
        assert_eq!(state.flags(), 0);
    }

    #[test]
    fn right_side_alone_and_mixed_sides() {
        let mut state = ModifierState::default();
        state.update(0xE7, true); // right Command
        state.update(0xE0, true); // left Control
        state.update(0xE6, true); // right Option
        assert_eq!(state.flags(), FLAG_COMMAND | FLAG_CONTROL | FLAG_ALTERNATE);
        state.update(0xE4, false); // right Control was never down
        assert_eq!(state.flags(), FLAG_COMMAND | FLAG_CONTROL | FLAG_ALTERNATE);
        state.update(0xE0, false);
        assert_eq!(state.flags(), FLAG_COMMAND | FLAG_ALTERNATE);
    }

    #[test]
    fn repeated_press_needs_one_release() {
        // Key repeat sends press again; one release ends it.
        let mut state = ModifierState::default();
        state.update(0xE3, true);
        state.update(0xE3, true);
        state.update(0xE3, false);
        assert_eq!(state.flags(), 0);
    }

    #[test]
    fn all_modifiers_at_once() {
        let mut state = ModifierState::default();
        for usage in 0xE0..=0xE7 {
            state.update(usage, true);
        }
        assert_eq!(
            state.flags(),
            FLAG_SHIFT | FLAG_CONTROL | FLAG_ALTERNATE | FLAG_COMMAND
        );
        for usage in 0xE0..=0xE3 {
            state.update(usage, false);
        }
        assert_eq!(
            state.flags(),
            FLAG_SHIFT | FLAG_CONTROL | FLAG_ALTERNATE | FLAG_COMMAND
        );
    }

    #[test]
    fn other_keys_do_not_change_flags() {
        let mut state = ModifierState::default();
        state.update(0xE1, true);
        for usage in [0x04, 0x28, 0x65, 0xE8, 0x1E1, u32::MAX] {
            state.update(usage, true);
            state.update(usage, false);
        }
        assert_eq!(state.flags(), FLAG_SHIFT);
    }

    #[test]
    fn caps_lock_toggles_on_press() {
        let mut state = ModifierState::default();
        state.update(0x39, true);
        assert_eq!(state.flags(), FLAG_ALPHA_SHIFT);
        state.update(0x39, false);
        assert_eq!(state.flags(), FLAG_ALPHA_SHIFT, "release keeps it on");
        state.update(0x39, true);
        assert_eq!(state.flags(), 0, "second press turns it off");
        state.update(0x39, false);
        assert_eq!(state.flags(), 0);
    }

    #[test]
    fn caps_lock_combines_with_held_modifiers() {
        let mut state = ModifierState::default();
        state.update(0x39, true);
        state.update(0x39, false);
        state.update(0xE5, true);
        assert_eq!(state.flags(), FLAG_ALPHA_SHIFT | FLAG_SHIFT);
        state.update(0xE5, false);
        assert_eq!(state.flags(), FLAG_ALPHA_SHIFT);
    }

    #[test]
    fn reset_releases_held_modifiers() {
        let mut state = ModifierState::default();
        for usage in 0xE0..=0xE7 {
            state.update(usage, true);
        }
        state.reset();
        assert_eq!(state.flags(), 0);
        assert_eq!(state, ModifierState::default());
        // Releases that arrive after the reset change nothing.
        state.update(0xE1, false);
        assert_eq!(state.flags(), 0);
    }

    #[test]
    fn reset_keeps_caps_lock() {
        let mut state = ModifierState::default();
        state.update(0x39, true);
        state.update(0xE3, true);
        state.reset();
        assert_eq!(state.flags(), FLAG_ALPHA_SHIFT);
    }

    #[test]
    fn modifier_flags_are_distinct() {
        let all = [
            Modifier::Shift,
            Modifier::Control,
            Modifier::Option,
            Modifier::Command,
            Modifier::CapsLock,
        ];
        let combined = all.iter().fold(0, |acc, m| acc | m.flag());
        assert_eq!(combined.count_ones(), 5);
        assert_eq!(Modifier::Option.flag(), FLAG_ALTERNATE);
        assert_eq!(Modifier::CapsLock.flag(), FLAG_ALPHA_SHIFT);
    }

    #[test]
    fn modifier_state_agrees_with_modifier_for_usage() {
        for usage in 0xE0..=0xE7 {
            let mut state = ModifierState::default();
            state.update(usage, true);
            let modifier = modifier_for_usage(usage).expect("modifier usage");
            assert_eq!(state.flags(), modifier.flag(), "usage {usage:#04x}");
            assert!(hid_to_mac_keycode(usage).is_some(), "usage {usage:#04x}");
        }
        let mut state = ModifierState::default();
        state.update(0x39, true);
        assert_eq!(state.flags(), Modifier::CapsLock.flag());
    }
}
