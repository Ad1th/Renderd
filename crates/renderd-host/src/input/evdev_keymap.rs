//! Maps USB HID keyboard usages to Linux evdev key codes.
//!
//! The viewer sends each key as a usage ID on the HID Keyboard/Keypad page
//! (0x07). A Linux host replays keys through the desktop's Remote Desktop
//! portal, which takes evdev key codes (`KEY_*` in
//! `linux/input-event-codes.h`). Those name the physical key position, and
//! the compositor's keymap picks the character, as on the viewer's side.
//!
//! The table follows the kernel's own HID keyboard table
//! (`drivers/hid/hid-input.c`), so a key sent here behaves like the same key
//! on a USB keyboard plugged into the host. It is pure, so it builds and
//! tests on every host.

use super::state::Button;

// Key codes from linux/input-event-codes.h.

const KEY_ESC: u16 = 1;
const KEY_1: u16 = 2;
const KEY_0: u16 = 11;
const KEY_MINUS: u16 = 12;
const KEY_EQUAL: u16 = 13;
const KEY_BACKSPACE: u16 = 14;
const KEY_TAB: u16 = 15;
const KEY_Q: u16 = 16;
const KEY_W: u16 = 17;
const KEY_E: u16 = 18;
const KEY_R: u16 = 19;
const KEY_T: u16 = 20;
const KEY_Y: u16 = 21;
const KEY_U: u16 = 22;
const KEY_I: u16 = 23;
const KEY_O: u16 = 24;
const KEY_P: u16 = 25;
const KEY_LEFTBRACE: u16 = 26;
const KEY_RIGHTBRACE: u16 = 27;
const KEY_ENTER: u16 = 28;
const KEY_LEFTCTRL: u16 = 29;
const KEY_A: u16 = 30;
const KEY_S: u16 = 31;
const KEY_D: u16 = 32;
const KEY_F: u16 = 33;
const KEY_G: u16 = 34;
const KEY_H: u16 = 35;
const KEY_J: u16 = 36;
const KEY_K: u16 = 37;
const KEY_L: u16 = 38;
const KEY_SEMICOLON: u16 = 39;
const KEY_APOSTROPHE: u16 = 40;
const KEY_GRAVE: u16 = 41;
const KEY_LEFTSHIFT: u16 = 42;
const KEY_BACKSLASH: u16 = 43;
const KEY_Z: u16 = 44;
const KEY_X: u16 = 45;
const KEY_C: u16 = 46;
const KEY_V: u16 = 47;
const KEY_B: u16 = 48;
const KEY_N: u16 = 49;
const KEY_M: u16 = 50;
const KEY_COMMA: u16 = 51;
const KEY_DOT: u16 = 52;
const KEY_SLASH: u16 = 53;
const KEY_RIGHTSHIFT: u16 = 54;
const KEY_KPASTERISK: u16 = 55;
const KEY_LEFTALT: u16 = 56;
const KEY_SPACE: u16 = 57;
const KEY_CAPSLOCK: u16 = 58;
const KEY_F1: u16 = 59;
const KEY_F10: u16 = 68;
const KEY_NUMLOCK: u16 = 69;
const KEY_SCROLLLOCK: u16 = 70;
const KEY_KP7: u16 = 71;
const KEY_KP8: u16 = 72;
const KEY_KP9: u16 = 73;
const KEY_KPMINUS: u16 = 74;
const KEY_KP4: u16 = 75;
const KEY_KP5: u16 = 76;
const KEY_KP6: u16 = 77;
const KEY_KPPLUS: u16 = 78;
const KEY_KP1: u16 = 79;
const KEY_KP2: u16 = 80;
const KEY_KP3: u16 = 81;
const KEY_KP0: u16 = 82;
const KEY_KPDOT: u16 = 83;
const KEY_ZENKAKUHANKAKU: u16 = 85;
/// The extra key left of Z on ISO keyboards.
const KEY_102ND: u16 = 86;
const KEY_F11: u16 = 87;
const KEY_F12: u16 = 88;
const KEY_RO: u16 = 89;
const KEY_KATAKANA: u16 = 90;
const KEY_HIRAGANA: u16 = 91;
const KEY_HENKAN: u16 = 92;
const KEY_KATAKANAHIRAGANA: u16 = 93;
const KEY_MUHENKAN: u16 = 94;
const KEY_KPJPCOMMA: u16 = 95;
const KEY_KPENTER: u16 = 96;
const KEY_RIGHTCTRL: u16 = 97;
const KEY_KPSLASH: u16 = 98;
/// Print Screen.
const KEY_SYSRQ: u16 = 99;
const KEY_RIGHTALT: u16 = 100;
const KEY_HOME: u16 = 102;
const KEY_UP: u16 = 103;
const KEY_PAGEUP: u16 = 104;
const KEY_LEFT: u16 = 105;
const KEY_RIGHT: u16 = 106;
const KEY_END: u16 = 107;
const KEY_DOWN: u16 = 108;
const KEY_PAGEDOWN: u16 = 109;
const KEY_INSERT: u16 = 110;
/// Forward delete.
const KEY_DELETE: u16 = 111;
const KEY_MUTE: u16 = 113;
const KEY_VOLUMEDOWN: u16 = 114;
const KEY_VOLUMEUP: u16 = 115;
const KEY_POWER: u16 = 116;
const KEY_KPEQUAL: u16 = 117;
const KEY_PAUSE: u16 = 119;
const KEY_KPCOMMA: u16 = 121;
const KEY_HANGEUL: u16 = 122;
const KEY_HANJA: u16 = 123;
const KEY_YEN: u16 = 124;
const KEY_LEFTMETA: u16 = 125;
const KEY_RIGHTMETA: u16 = 126;
/// The PC Menu (Application) key.
const KEY_COMPOSE: u16 = 127;
const KEY_STOP: u16 = 128;
const KEY_AGAIN: u16 = 129;
const KEY_PROPS: u16 = 130;
const KEY_UNDO: u16 = 131;
const KEY_FRONT: u16 = 132;
const KEY_COPY: u16 = 133;
const KEY_OPEN: u16 = 134;
const KEY_PASTE: u16 = 135;
const KEY_FIND: u16 = 136;
const KEY_CUT: u16 = 137;
const KEY_HELP: u16 = 138;
const KEY_KPLEFTPAREN: u16 = 179;
const KEY_KPRIGHTPAREN: u16 = 180;
const KEY_F13: u16 = 183;

// Pointer button codes from linux/input-event-codes.h.

/// Primary button.
pub const BTN_LEFT: i32 = 0x110;
/// Secondary button.
pub const BTN_RIGHT: i32 = 0x111;
/// Wheel button.
pub const BTN_MIDDLE: i32 = 0x112;
/// Side button that goes back.
pub const BTN_SIDE: i32 = 0x113;
/// Side button that goes forward.
pub const BTN_EXTRA: i32 = 0x114;

/// The evdev key code for the HID usage `usage` on the Keyboard/Keypad page,
/// or `None` for a usage the host has no key for.
///
/// `usage` is the usage ID alone (0x04 for A), not combined with the page.
#[must_use]
// One arm per key reads best as a table.
#[allow(clippy::cast_possible_truncation, clippy::too_many_lines)]
pub const fn hid_to_evdev_keycode(usage: u32) -> Option<u16> {
    let code = match usage {
        // Letters, in alphabetical order of their usages.
        0x04 => KEY_A,
        0x05 => KEY_B,
        0x06 => KEY_C,
        0x07 => KEY_D,
        0x08 => KEY_E,
        0x09 => KEY_F,
        0x0A => KEY_G,
        0x0B => KEY_H,
        0x0C => KEY_I,
        0x0D => KEY_J,
        0x0E => KEY_K,
        0x0F => KEY_L,
        0x10 => KEY_M,
        0x11 => KEY_N,
        0x12 => KEY_O,
        0x13 => KEY_P,
        0x14 => KEY_Q,
        0x15 => KEY_R,
        0x16 => KEY_S,
        0x17 => KEY_T,
        0x18 => KEY_U,
        0x19 => KEY_V,
        0x1A => KEY_W,
        0x1B => KEY_X,
        0x1C => KEY_Y,
        0x1D => KEY_Z,
        // 1 to 9 are consecutive in both tables; 0 comes after 9 in both.
        0x1E..=0x26 => KEY_1 + (usage - 0x1E) as u16,
        0x27 => KEY_0,
        0x28 => KEY_ENTER,
        0x29 => KEY_ESC,
        0x2A => KEY_BACKSPACE,
        0x2B => KEY_TAB,
        0x2C => KEY_SPACE,
        0x2D => KEY_MINUS,
        0x2E => KEY_EQUAL,
        0x2F => KEY_LEFTBRACE,
        0x30 => KEY_RIGHTBRACE,
        // Backslash (0x31) and Non-US # (0x32): the ISO # key sits where
        // ANSI has backslash, and the kernel sends both as one key.
        0x31 | 0x32 => KEY_BACKSLASH,
        0x33 => KEY_SEMICOLON,
        0x34 => KEY_APOSTROPHE,
        0x35 => KEY_GRAVE,
        0x36 => KEY_COMMA,
        0x37 => KEY_DOT,
        0x38 => KEY_SLASH,
        0x39 => KEY_CAPSLOCK,
        // F1 to F10 are consecutive; F11 and F12 are not.
        0x3A..=0x43 => KEY_F1 + (usage - 0x3A) as u16,
        0x44 => KEY_F11,
        0x45 => KEY_F12,
        0x46 => KEY_SYSRQ,
        0x47 => KEY_SCROLLLOCK,
        0x48 => KEY_PAUSE,
        0x49 => KEY_INSERT,
        0x4A => KEY_HOME,
        0x4B => KEY_PAGEUP,
        0x4C => KEY_DELETE,
        0x4D => KEY_END,
        0x4E => KEY_PAGEDOWN,
        0x4F => KEY_RIGHT,
        0x50 => KEY_LEFT,
        0x51 => KEY_DOWN,
        0x52 => KEY_UP,
        0x53 => KEY_NUMLOCK,
        0x54 => KEY_KPSLASH,
        0x55 => KEY_KPASTERISK,
        0x56 => KEY_KPMINUS,
        0x57 => KEY_KPPLUS,
        0x58 => KEY_KPENTER,
        0x59 => KEY_KP1,
        0x5A => KEY_KP2,
        0x5B => KEY_KP3,
        0x5C => KEY_KP4,
        0x5D => KEY_KP5,
        0x5E => KEY_KP6,
        0x5F => KEY_KP7,
        0x60 => KEY_KP8,
        0x61 => KEY_KP9,
        0x62 => KEY_KP0,
        0x63 => KEY_KPDOT,
        0x64 => KEY_102ND,
        0x65 => KEY_COMPOSE,
        0x66 => KEY_POWER,
        0x67 => KEY_KPEQUAL,
        // F13 to F24 are consecutive.
        0x68..=0x73 => KEY_F13 + (usage - 0x68) as u16,
        0x74 => KEY_OPEN,
        0x75 => KEY_HELP,
        0x76 => KEY_PROPS,
        0x77 => KEY_FRONT,
        0x78 => KEY_STOP,
        0x79 => KEY_AGAIN,
        0x7A => KEY_UNDO,
        0x7B => KEY_CUT,
        0x7C => KEY_COPY,
        0x7D => KEY_PASTE,
        0x7E => KEY_FIND,
        0x7F => KEY_MUTE,
        0x80 => KEY_VOLUMEUP,
        0x81 => KEY_VOLUMEDOWN,
        0x85 => KEY_KPCOMMA,
        0x87 => KEY_RO,               // International1
        0x88 => KEY_KATAKANAHIRAGANA, // International2
        0x89 => KEY_YEN,              // International3
        0x8A => KEY_HENKAN,           // International4
        0x8B => KEY_MUHENKAN,         // International5
        0x8C => KEY_KPJPCOMMA,        // International6
        0x90 => KEY_HANGEUL,          // LANG1
        0x91 => KEY_HANJA,            // LANG2
        0x92 => KEY_KATAKANA,         // LANG3
        0x93 => KEY_HIRAGANA,         // LANG4
        0x94 => KEY_ZENKAKUHANKAKU,   // LANG5
        0xB6 => KEY_KPLEFTPAREN,
        0xB7 => KEY_KPRIGHTPAREN,
        // Modifiers. GUI is the Super (Windows, Command) key.
        0xE0 => KEY_LEFTCTRL,
        0xE1 => KEY_LEFTSHIFT,
        0xE2 => KEY_LEFTALT,
        0xE3 => KEY_LEFTMETA,
        0xE4 => KEY_RIGHTCTRL,
        0xE5 => KEY_RIGHTSHIFT,
        0xE6 => KEY_RIGHTALT,
        0xE7 => KEY_RIGHTMETA,
        _ => return None,
    };
    Some(code)
}

/// The evdev button code for `button`, as the portal's pointer button call
/// takes it.
#[must_use]
pub const fn evdev_button(button: Button) -> i32 {
    match button {
        Button::Left => BTN_LEFT,
        Button::Right => BTN_RIGHT,
        Button::Middle => BTN_MIDDLE,
        Button::Back => BTN_SIDE,
        Button::Forward => BTN_EXTRA,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(usage: u32) -> u16 {
        hid_to_evdev_keycode(usage).unwrap_or_else(|| panic!("no key for usage {usage:#04x}"))
    }

    #[test]
    fn test_letters_follow_the_kernel_table() {
        // a..z in usage order, as linux/input-event-codes.h numbers them.
        let expected = [
            30, 48, 46, 32, 18, 33, 34, 35, 23, 36, 37, 38, 50, 49, 24, 25, 16, 19, 31, 20, 22, 47,
            17, 45, 21, 44,
        ];
        for ((usage, letter), &code) in (0x04..).zip('a'..='z').zip(expected.iter()) {
            assert_eq!(map(usage), code, "letter {letter}");
        }
        assert_eq!(map(0x04), KEY_A);
        assert_eq!(map(0x1D), KEY_Z);
        assert_eq!(map(0x14), KEY_Q);
    }

    #[test]
    fn test_digits_run_one_to_nine_then_zero() {
        assert_eq!(map(0x1E), 2, "1");
        assert_eq!(map(0x1F), 3, "2");
        assert_eq!(map(0x26), 10, "9");
        assert_eq!(map(0x27), 11, "0");
    }

    #[test]
    fn test_editing_and_punctuation_keys() {
        assert_eq!(map(0x28), 28, "Enter");
        assert_eq!(map(0x29), 1, "Escape");
        assert_eq!(map(0x2A), 14, "Backspace");
        assert_eq!(map(0x2B), 15, "Tab");
        assert_eq!(map(0x2C), 57, "Space");
        assert_eq!(map(0x2D), 12, "-");
        assert_eq!(map(0x2E), 13, "=");
        assert_eq!(map(0x2F), 26, "[");
        assert_eq!(map(0x30), 27, "]");
        assert_eq!(map(0x31), 43, "\\");
        assert_eq!(map(0x33), 39, ";");
        assert_eq!(map(0x34), 40, "'");
        assert_eq!(map(0x35), 41, "`");
        assert_eq!(map(0x36), 51, ",");
        assert_eq!(map(0x37), 52, ".");
        assert_eq!(map(0x38), 53, "/");
        assert_eq!(map(0x39), 58, "Caps Lock");
    }

    #[test]
    fn test_iso_keys() {
        assert_eq!(map(0x64), KEY_102ND, "Non-US backslash");
        assert_eq!(map(0x64), 86);
        assert_eq!(map(0x32), map(0x31), "Non-US # shares the backslash key");
    }

    #[test]
    fn test_modifiers_e0_to_e7() {
        let expected = [29, 42, 56, 125, 97, 54, 100, 126];
        for (usage, &code) in (0xE0..).zip(expected.iter()) {
            assert_eq!(map(usage), code, "modifier {usage:#04x}");
        }
        assert_eq!(hid_to_evdev_keycode(0xE8), None);
    }

    #[test]
    fn test_function_keys_f1_to_f24() {
        let expected = [
            59, 60, 61, 62, 63, 64, 65, 66, 67, 68, 87, 88, // F1-F12
            183, 184, 185, 186, 187, 188, 189, 190, 191, 192, 193, 194, // F13-F24
        ];
        let usages = (0x3A..=0x45).chain(0x68..=0x73);
        for (n, (usage, &code)) in usages.zip(expected.iter()).enumerate() {
            assert_eq!(map(usage), code, "F{}", n + 1);
        }
    }

    #[test]
    fn test_navigation_and_arrows() {
        assert_eq!(map(0x46), 99, "Print Screen");
        assert_eq!(map(0x47), 70, "Scroll Lock");
        assert_eq!(map(0x48), 119, "Pause");
        assert_eq!(map(0x49), 110, "Insert");
        assert_eq!(map(0x4A), 102, "Home");
        assert_eq!(map(0x4B), 104, "Page Up");
        assert_eq!(map(0x4C), 111, "Delete");
        assert_eq!(map(0x4D), 107, "End");
        assert_eq!(map(0x4E), 109, "Page Down");
        assert_eq!(map(0x4F), 106, "Right");
        assert_eq!(map(0x50), 105, "Left");
        assert_eq!(map(0x51), 108, "Down");
        assert_eq!(map(0x52), 103, "Up");
    }

    #[test]
    fn test_keypad() {
        assert_eq!(map(0x53), 69, "Num Lock");
        assert_eq!(map(0x54), 98, "KP /");
        assert_eq!(map(0x55), 55, "KP *");
        assert_eq!(map(0x56), 74, "KP -");
        assert_eq!(map(0x57), 78, "KP +");
        assert_eq!(map(0x58), 96, "KP Enter");
        let digits = [(0x59, 79), (0x5A, 80), (0x5B, 81), (0x5C, 75), (0x5D, 76)];
        let more = [(0x5E, 77), (0x5F, 71), (0x60, 72), (0x61, 73), (0x62, 82)];
        for (usage, code) in digits.into_iter().chain(more) {
            assert_eq!(map(usage), code, "keypad {usage:#04x}");
        }
        assert_eq!(map(0x63), 83, "KP .");
        assert_eq!(map(0x67), 117, "KP =");
        assert_eq!(map(0x85), 121, "KP ,");
    }

    #[test]
    fn test_system_media_and_international_keys() {
        assert_eq!(map(0x65), 127, "Application (Menu)");
        assert_eq!(map(0x66), 116, "Power");
        assert_eq!(map(0x7F), 113, "Mute");
        assert_eq!(map(0x80), 115, "Volume Up");
        assert_eq!(map(0x81), 114, "Volume Down");
        assert_eq!(map(0x87), 89, "International1 (Ro)");
        assert_eq!(map(0x89), 124, "International3 (Yen)");
        assert_eq!(map(0x90), 122, "LANG1 (Hangeul)");
        assert_eq!(map(0x91), 123, "LANG2 (Hanja)");
    }

    #[test]
    fn test_unknown_usages_have_no_key() {
        for usage in [
            0x00, 0x01, 0x02, 0x03, 0x82, 0x83, 0x84, 0x86, 0xA5, 0xFF, 0x1_0004,
        ] {
            assert_eq!(hid_to_evdev_keycode(usage), None, "usage {usage:#x}");
        }
    }

    #[test]
    fn test_no_two_usages_share_a_key_except_hash_and_backslash() {
        let mut seen = std::collections::HashMap::new();
        for usage in 0..=0xFF {
            if let Some(code) = hid_to_evdev_keycode(usage) {
                if let Some(other) = seen.insert(code, usage) {
                    assert_eq!((other, usage), (0x31, 0x32), "code {code} is shared");
                }
            }
        }
        // Every mapped key fits the 8-bit range the kernel's table uses.
        assert!(seen.keys().all(|&code| code > 0 && code < 0x100));
    }

    #[test]
    fn test_buttons_use_evdev_codes() {
        assert_eq!(evdev_button(Button::Left), 0x110);
        assert_eq!(evdev_button(Button::Right), 0x111);
        assert_eq!(evdev_button(Button::Middle), 0x112);
        assert_eq!(evdev_button(Button::Back), 0x113);
        assert_eq!(evdev_button(Button::Forward), 0x114);
    }
}
