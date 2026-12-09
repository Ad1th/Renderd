//! Maps winit physical key codes to USB HID usages on the Keyboard/Keypad
//! page (0x07), the key numbering `KeyEvent.usage` carries to the host.
//!
//! The mapping names the physical key, not the character it types, so the
//! host's keyboard layout decides what comes out.

use winit::keyboard::KeyCode;

/// Returns the HID usage (page 0x07) for a winit physical key code, or `None`
/// for keys the host cannot inject.
// One flat table reads better than splitting it by key group.
#[allow(clippy::too_many_lines)]
#[must_use]
pub const fn keycode_to_hid(code: KeyCode) -> Option<u32> {
    let usage = match code {
        // Letters: 0x04 (A) to 0x1D (Z).
        KeyCode::KeyA => 0x04,
        KeyCode::KeyB => 0x05,
        KeyCode::KeyC => 0x06,
        KeyCode::KeyD => 0x07,
        KeyCode::KeyE => 0x08,
        KeyCode::KeyF => 0x09,
        KeyCode::KeyG => 0x0A,
        KeyCode::KeyH => 0x0B,
        KeyCode::KeyI => 0x0C,
        KeyCode::KeyJ => 0x0D,
        KeyCode::KeyK => 0x0E,
        KeyCode::KeyL => 0x0F,
        KeyCode::KeyM => 0x10,
        KeyCode::KeyN => 0x11,
        KeyCode::KeyO => 0x12,
        KeyCode::KeyP => 0x13,
        KeyCode::KeyQ => 0x14,
        KeyCode::KeyR => 0x15,
        KeyCode::KeyS => 0x16,
        KeyCode::KeyT => 0x17,
        KeyCode::KeyU => 0x18,
        KeyCode::KeyV => 0x19,
        KeyCode::KeyW => 0x1A,
        KeyCode::KeyX => 0x1B,
        KeyCode::KeyY => 0x1C,
        KeyCode::KeyZ => 0x1D,
        // Digits: 0x1E (1) to 0x26 (9), then 0x27 (0).
        KeyCode::Digit1 => 0x1E,
        KeyCode::Digit2 => 0x1F,
        KeyCode::Digit3 => 0x20,
        KeyCode::Digit4 => 0x21,
        KeyCode::Digit5 => 0x22,
        KeyCode::Digit6 => 0x23,
        KeyCode::Digit7 => 0x24,
        KeyCode::Digit8 => 0x25,
        KeyCode::Digit9 => 0x26,
        KeyCode::Digit0 => 0x27,
        // Whitespace and editing.
        KeyCode::Enter => 0x28,
        KeyCode::Escape => 0x29,
        KeyCode::Backspace => 0x2A,
        KeyCode::Tab => 0x2B,
        KeyCode::Space => 0x2C,
        // Punctuation, named by its position on a US layout. 0x32 (Non-US #)
        // has no winit code of its own: that key reports Backslash.
        KeyCode::Minus => 0x2D,
        KeyCode::Equal => 0x2E,
        KeyCode::BracketLeft => 0x2F,
        KeyCode::BracketRight => 0x30,
        KeyCode::Backslash => 0x31,
        KeyCode::Semicolon => 0x33,
        KeyCode::Quote => 0x34,
        KeyCode::Backquote => 0x35,
        KeyCode::Comma => 0x36,
        KeyCode::Period => 0x37,
        KeyCode::Slash => 0x38,
        // International keys on ISO, JIS and Korean keyboards.
        KeyCode::IntlBackslash => 0x64,
        KeyCode::IntlRo => 0x87,
        KeyCode::IntlYen => 0x89,
        KeyCode::Lang1 => 0x90,
        KeyCode::Lang2 => 0x91,
        // Caps Lock and F1 to F12.
        KeyCode::CapsLock => 0x39,
        KeyCode::F1 => 0x3A,
        KeyCode::F2 => 0x3B,
        KeyCode::F3 => 0x3C,
        KeyCode::F4 => 0x3D,
        KeyCode::F5 => 0x3E,
        KeyCode::F6 => 0x3F,
        KeyCode::F7 => 0x40,
        KeyCode::F8 => 0x41,
        KeyCode::F9 => 0x42,
        KeyCode::F10 => 0x43,
        KeyCode::F11 => 0x44,
        KeyCode::F12 => 0x45,
        // F13 to F24.
        KeyCode::F13 => 0x68,
        KeyCode::F14 => 0x69,
        KeyCode::F15 => 0x6A,
        KeyCode::F16 => 0x6B,
        KeyCode::F17 => 0x6C,
        KeyCode::F18 => 0x6D,
        KeyCode::F19 => 0x6E,
        KeyCode::F20 => 0x6F,
        KeyCode::F21 => 0x70,
        KeyCode::F22 => 0x71,
        KeyCode::F23 => 0x72,
        KeyCode::F24 => 0x73,
        // Print Screen, Scroll Lock, Pause and the navigation block.
        KeyCode::PrintScreen => 0x46,
        KeyCode::ScrollLock => 0x47,
        KeyCode::Pause => 0x48,
        KeyCode::Insert => 0x49,
        KeyCode::Home => 0x4A,
        KeyCode::PageUp => 0x4B,
        KeyCode::Delete => 0x4C,
        KeyCode::End => 0x4D,
        KeyCode::PageDown => 0x4E,
        // Arrows.
        KeyCode::ArrowRight => 0x4F,
        KeyCode::ArrowLeft => 0x50,
        KeyCode::ArrowDown => 0x51,
        KeyCode::ArrowUp => 0x52,
        // Num Lock and the main numeric keypad.
        KeyCode::NumLock => 0x53,
        KeyCode::NumpadDivide => 0x54,
        KeyCode::NumpadMultiply => 0x55,
        KeyCode::NumpadSubtract => 0x56,
        KeyCode::NumpadAdd => 0x57,
        KeyCode::NumpadEnter => 0x58,
        KeyCode::Numpad1 => 0x59,
        KeyCode::Numpad2 => 0x5A,
        KeyCode::Numpad3 => 0x5B,
        KeyCode::Numpad4 => 0x5C,
        KeyCode::Numpad5 => 0x5D,
        KeyCode::Numpad6 => 0x5E,
        KeyCode::Numpad7 => 0x5F,
        KeyCode::Numpad8 => 0x60,
        KeyCode::Numpad9 => 0x61,
        KeyCode::Numpad0 => 0x62,
        KeyCode::NumpadDecimal => 0x63,
        KeyCode::NumpadEqual => 0x67,
        // Extended keypad keys. NumpadStar (a phone keypad *) has no usage of
        // its own and stays unmapped; the numpad * is NumpadMultiply.
        KeyCode::NumpadComma => 0x85,
        KeyCode::NumpadParenLeft => 0xB6,
        KeyCode::NumpadParenRight => 0xB7,
        KeyCode::NumpadBackspace => 0xBB,
        KeyCode::NumpadHash => 0xCC,
        KeyCode::NumpadMemoryStore => 0xD0,
        KeyCode::NumpadMemoryRecall => 0xD1,
        KeyCode::NumpadMemoryClear => 0xD2,
        KeyCode::NumpadMemoryAdd => 0xD3,
        KeyCode::NumpadMemorySubtract => 0xD4,
        KeyCode::NumpadClear => 0xD8,
        KeyCode::NumpadClearEntry => 0xD9,
        // Context menu and volume keys.
        KeyCode::ContextMenu => 0x65,
        KeyCode::AudioVolumeMute => 0x7F,
        KeyCode::AudioVolumeUp => 0x80,
        KeyCode::AudioVolumeDown => 0x81,
        // Modifiers: 0xE0 to 0xE7. winit 0.30 calls the Windows/Command key
        // Super; Left/Right GUI reaches macOS as Command.
        KeyCode::ControlLeft => 0xE0,
        KeyCode::ShiftLeft => 0xE1,
        KeyCode::AltLeft => 0xE2,
        KeyCode::SuperLeft => 0xE3,
        KeyCode::ControlRight => 0xE4,
        KeyCode::ShiftRight => 0xE5,
        KeyCode::AltRight => 0xE6,
        KeyCode::SuperRight => 0xE7,
        _ => return None,
    };
    Some(usage)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_letters_map_to_contiguous_usages() {
        let letters = [
            KeyCode::KeyA,
            KeyCode::KeyB,
            KeyCode::KeyC,
            KeyCode::KeyD,
            KeyCode::KeyE,
            KeyCode::KeyF,
            KeyCode::KeyG,
            KeyCode::KeyH,
            KeyCode::KeyI,
            KeyCode::KeyJ,
            KeyCode::KeyK,
            KeyCode::KeyL,
            KeyCode::KeyM,
            KeyCode::KeyN,
            KeyCode::KeyO,
            KeyCode::KeyP,
            KeyCode::KeyQ,
            KeyCode::KeyR,
            KeyCode::KeyS,
            KeyCode::KeyT,
            KeyCode::KeyU,
            KeyCode::KeyV,
            KeyCode::KeyW,
            KeyCode::KeyX,
            KeyCode::KeyY,
            KeyCode::KeyZ,
        ];
        for (i, code) in (0x04u32..).zip(letters) {
            assert_eq!(keycode_to_hid(code), Some(i), "{code:?}");
        }
    }

    #[test]
    fn test_digits_follow_hid_order() {
        let digits = [
            KeyCode::Digit1,
            KeyCode::Digit2,
            KeyCode::Digit3,
            KeyCode::Digit4,
            KeyCode::Digit5,
            KeyCode::Digit6,
            KeyCode::Digit7,
            KeyCode::Digit8,
            KeyCode::Digit9,
            KeyCode::Digit0,
        ];
        for (i, code) in (0x1Eu32..).zip(digits) {
            assert_eq!(keycode_to_hid(code), Some(i), "{code:?}");
        }
    }

    #[test]
    fn test_whitespace_and_editing_keys() {
        assert_eq!(keycode_to_hid(KeyCode::Enter), Some(0x28));
        assert_eq!(keycode_to_hid(KeyCode::Escape), Some(0x29));
        assert_eq!(keycode_to_hid(KeyCode::Backspace), Some(0x2A));
        assert_eq!(keycode_to_hid(KeyCode::Tab), Some(0x2B));
        assert_eq!(keycode_to_hid(KeyCode::Space), Some(0x2C));
    }

    #[test]
    fn test_punctuation_keys() {
        let expected = [
            (KeyCode::Minus, 0x2D),
            (KeyCode::Equal, 0x2E),
            (KeyCode::BracketLeft, 0x2F),
            (KeyCode::BracketRight, 0x30),
            (KeyCode::Backslash, 0x31),
            (KeyCode::Semicolon, 0x33),
            (KeyCode::Quote, 0x34),
            (KeyCode::Backquote, 0x35),
            (KeyCode::Comma, 0x36),
            (KeyCode::Period, 0x37),
            (KeyCode::Slash, 0x38),
        ];
        for (code, usage) in expected {
            assert_eq!(keycode_to_hid(code), Some(usage), "{code:?}");
        }
    }

    #[test]
    fn test_international_keys() {
        assert_eq!(keycode_to_hid(KeyCode::IntlBackslash), Some(0x64));
        assert_eq!(keycode_to_hid(KeyCode::IntlRo), Some(0x87));
        assert_eq!(keycode_to_hid(KeyCode::IntlYen), Some(0x89));
        assert_eq!(keycode_to_hid(KeyCode::Lang1), Some(0x90));
        assert_eq!(keycode_to_hid(KeyCode::Lang2), Some(0x91));
    }

    #[test]
    fn test_caps_lock_and_f1_to_f12() {
        assert_eq!(keycode_to_hid(KeyCode::CapsLock), Some(0x39));
        let keys = [
            KeyCode::F1,
            KeyCode::F2,
            KeyCode::F3,
            KeyCode::F4,
            KeyCode::F5,
            KeyCode::F6,
            KeyCode::F7,
            KeyCode::F8,
            KeyCode::F9,
            KeyCode::F10,
            KeyCode::F11,
            KeyCode::F12,
        ];
        for (i, code) in (0x3Au32..).zip(keys) {
            assert_eq!(keycode_to_hid(code), Some(i), "{code:?}");
        }
    }

    #[test]
    fn test_f13_to_f24() {
        let keys = [
            KeyCode::F13,
            KeyCode::F14,
            KeyCode::F15,
            KeyCode::F16,
            KeyCode::F17,
            KeyCode::F18,
            KeyCode::F19,
            KeyCode::F20,
            KeyCode::F21,
            KeyCode::F22,
            KeyCode::F23,
            KeyCode::F24,
        ];
        for (i, code) in (0x68u32..).zip(keys) {
            assert_eq!(keycode_to_hid(code), Some(i), "{code:?}");
        }
        assert_eq!(keycode_to_hid(KeyCode::F25), None);
    }

    #[test]
    fn test_system_and_navigation_keys() {
        let keys = [
            KeyCode::PrintScreen,
            KeyCode::ScrollLock,
            KeyCode::Pause,
            KeyCode::Insert,
            KeyCode::Home,
            KeyCode::PageUp,
            KeyCode::Delete,
            KeyCode::End,
            KeyCode::PageDown,
        ];
        for (i, code) in (0x46u32..).zip(keys) {
            assert_eq!(keycode_to_hid(code), Some(i), "{code:?}");
        }
    }

    #[test]
    fn test_arrow_keys() {
        assert_eq!(keycode_to_hid(KeyCode::ArrowRight), Some(0x4F));
        assert_eq!(keycode_to_hid(KeyCode::ArrowLeft), Some(0x50));
        assert_eq!(keycode_to_hid(KeyCode::ArrowDown), Some(0x51));
        assert_eq!(keycode_to_hid(KeyCode::ArrowUp), Some(0x52));
    }

    #[test]
    fn test_numeric_keypad() {
        let keys = [
            KeyCode::NumLock,
            KeyCode::NumpadDivide,
            KeyCode::NumpadMultiply,
            KeyCode::NumpadSubtract,
            KeyCode::NumpadAdd,
            KeyCode::NumpadEnter,
            KeyCode::Numpad1,
            KeyCode::Numpad2,
            KeyCode::Numpad3,
            KeyCode::Numpad4,
            KeyCode::Numpad5,
            KeyCode::Numpad6,
            KeyCode::Numpad7,
            KeyCode::Numpad8,
            KeyCode::Numpad9,
            KeyCode::Numpad0,
            KeyCode::NumpadDecimal,
        ];
        for (i, code) in (0x53u32..).zip(keys) {
            assert_eq!(keycode_to_hid(code), Some(i), "{code:?}");
        }
        assert_eq!(keycode_to_hid(KeyCode::NumpadEqual), Some(0x67));
    }

    #[test]
    fn test_extended_keypad_keys() {
        let expected = [
            (KeyCode::NumpadComma, 0x85),
            (KeyCode::NumpadParenLeft, 0xB6),
            (KeyCode::NumpadParenRight, 0xB7),
            (KeyCode::NumpadBackspace, 0xBB),
            (KeyCode::NumpadHash, 0xCC),
            (KeyCode::NumpadMemoryStore, 0xD0),
            (KeyCode::NumpadMemoryRecall, 0xD1),
            (KeyCode::NumpadMemoryClear, 0xD2),
            (KeyCode::NumpadMemoryAdd, 0xD3),
            (KeyCode::NumpadMemorySubtract, 0xD4),
            (KeyCode::NumpadClear, 0xD8),
            (KeyCode::NumpadClearEntry, 0xD9),
        ];
        for (code, usage) in expected {
            assert_eq!(keycode_to_hid(code), Some(usage), "{code:?}");
        }
        assert_eq!(keycode_to_hid(KeyCode::NumpadStar), None);
    }

    #[test]
    fn test_context_menu_and_volume_keys() {
        assert_eq!(keycode_to_hid(KeyCode::ContextMenu), Some(0x65));
        assert_eq!(keycode_to_hid(KeyCode::AudioVolumeMute), Some(0x7F));
        assert_eq!(keycode_to_hid(KeyCode::AudioVolumeUp), Some(0x80));
        assert_eq!(keycode_to_hid(KeyCode::AudioVolumeDown), Some(0x81));
    }

    #[test]
    fn test_modifier_keys() {
        let keys = [
            KeyCode::ControlLeft,
            KeyCode::ShiftLeft,
            KeyCode::AltLeft,
            KeyCode::SuperLeft,
            KeyCode::ControlRight,
            KeyCode::ShiftRight,
            KeyCode::AltRight,
            KeyCode::SuperRight,
        ];
        for (i, code) in (0xE0u32..).zip(keys) {
            assert_eq!(keycode_to_hid(code), Some(i), "{code:?}");
        }
    }

    /// Every `KeyCode` variant winit 0.30 defines, mapped or not.
    const ALL_KEY_CODES: [KeyCode; 194] = [
        KeyCode::Backquote,
        KeyCode::Backslash,
        KeyCode::BracketLeft,
        KeyCode::BracketRight,
        KeyCode::Comma,
        KeyCode::Digit0,
        KeyCode::Digit1,
        KeyCode::Digit2,
        KeyCode::Digit3,
        KeyCode::Digit4,
        KeyCode::Digit5,
        KeyCode::Digit6,
        KeyCode::Digit7,
        KeyCode::Digit8,
        KeyCode::Digit9,
        KeyCode::Equal,
        KeyCode::IntlBackslash,
        KeyCode::IntlRo,
        KeyCode::IntlYen,
        KeyCode::KeyA,
        KeyCode::KeyB,
        KeyCode::KeyC,
        KeyCode::KeyD,
        KeyCode::KeyE,
        KeyCode::KeyF,
        KeyCode::KeyG,
        KeyCode::KeyH,
        KeyCode::KeyI,
        KeyCode::KeyJ,
        KeyCode::KeyK,
        KeyCode::KeyL,
        KeyCode::KeyM,
        KeyCode::KeyN,
        KeyCode::KeyO,
        KeyCode::KeyP,
        KeyCode::KeyQ,
        KeyCode::KeyR,
        KeyCode::KeyS,
        KeyCode::KeyT,
        KeyCode::KeyU,
        KeyCode::KeyV,
        KeyCode::KeyW,
        KeyCode::KeyX,
        KeyCode::KeyY,
        KeyCode::KeyZ,
        KeyCode::Minus,
        KeyCode::Period,
        KeyCode::Quote,
        KeyCode::Semicolon,
        KeyCode::Slash,
        KeyCode::AltLeft,
        KeyCode::AltRight,
        KeyCode::Backspace,
        KeyCode::CapsLock,
        KeyCode::ContextMenu,
        KeyCode::ControlLeft,
        KeyCode::ControlRight,
        KeyCode::Enter,
        KeyCode::SuperLeft,
        KeyCode::SuperRight,
        KeyCode::ShiftLeft,
        KeyCode::ShiftRight,
        KeyCode::Space,
        KeyCode::Tab,
        KeyCode::Convert,
        KeyCode::KanaMode,
        KeyCode::Lang1,
        KeyCode::Lang2,
        KeyCode::Lang3,
        KeyCode::Lang4,
        KeyCode::Lang5,
        KeyCode::NonConvert,
        KeyCode::Delete,
        KeyCode::End,
        KeyCode::Help,
        KeyCode::Home,
        KeyCode::Insert,
        KeyCode::PageDown,
        KeyCode::PageUp,
        KeyCode::ArrowDown,
        KeyCode::ArrowLeft,
        KeyCode::ArrowRight,
        KeyCode::ArrowUp,
        KeyCode::NumLock,
        KeyCode::Numpad0,
        KeyCode::Numpad1,
        KeyCode::Numpad2,
        KeyCode::Numpad3,
        KeyCode::Numpad4,
        KeyCode::Numpad5,
        KeyCode::Numpad6,
        KeyCode::Numpad7,
        KeyCode::Numpad8,
        KeyCode::Numpad9,
        KeyCode::NumpadAdd,
        KeyCode::NumpadBackspace,
        KeyCode::NumpadClear,
        KeyCode::NumpadClearEntry,
        KeyCode::NumpadComma,
        KeyCode::NumpadDecimal,
        KeyCode::NumpadDivide,
        KeyCode::NumpadEnter,
        KeyCode::NumpadEqual,
        KeyCode::NumpadHash,
        KeyCode::NumpadMemoryAdd,
        KeyCode::NumpadMemoryClear,
        KeyCode::NumpadMemoryRecall,
        KeyCode::NumpadMemoryStore,
        KeyCode::NumpadMemorySubtract,
        KeyCode::NumpadMultiply,
        KeyCode::NumpadParenLeft,
        KeyCode::NumpadParenRight,
        KeyCode::NumpadStar,
        KeyCode::NumpadSubtract,
        KeyCode::Escape,
        KeyCode::Fn,
        KeyCode::FnLock,
        KeyCode::PrintScreen,
        KeyCode::ScrollLock,
        KeyCode::Pause,
        KeyCode::BrowserBack,
        KeyCode::BrowserFavorites,
        KeyCode::BrowserForward,
        KeyCode::BrowserHome,
        KeyCode::BrowserRefresh,
        KeyCode::BrowserSearch,
        KeyCode::BrowserStop,
        KeyCode::Eject,
        KeyCode::LaunchApp1,
        KeyCode::LaunchApp2,
        KeyCode::LaunchMail,
        KeyCode::MediaPlayPause,
        KeyCode::MediaSelect,
        KeyCode::MediaStop,
        KeyCode::MediaTrackNext,
        KeyCode::MediaTrackPrevious,
        KeyCode::Power,
        KeyCode::Sleep,
        KeyCode::AudioVolumeDown,
        KeyCode::AudioVolumeMute,
        KeyCode::AudioVolumeUp,
        KeyCode::WakeUp,
        KeyCode::Meta,
        KeyCode::Hyper,
        KeyCode::Turbo,
        KeyCode::Abort,
        KeyCode::Resume,
        KeyCode::Suspend,
        KeyCode::Again,
        KeyCode::Copy,
        KeyCode::Cut,
        KeyCode::Find,
        KeyCode::Open,
        KeyCode::Paste,
        KeyCode::Props,
        KeyCode::Select,
        KeyCode::Undo,
        KeyCode::Hiragana,
        KeyCode::Katakana,
        KeyCode::F1,
        KeyCode::F2,
        KeyCode::F3,
        KeyCode::F4,
        KeyCode::F5,
        KeyCode::F6,
        KeyCode::F7,
        KeyCode::F8,
        KeyCode::F9,
        KeyCode::F10,
        KeyCode::F11,
        KeyCode::F12,
        KeyCode::F13,
        KeyCode::F14,
        KeyCode::F15,
        KeyCode::F16,
        KeyCode::F17,
        KeyCode::F18,
        KeyCode::F19,
        KeyCode::F20,
        KeyCode::F21,
        KeyCode::F22,
        KeyCode::F23,
        KeyCode::F24,
        KeyCode::F25,
        KeyCode::F26,
        KeyCode::F27,
        KeyCode::F28,
        KeyCode::F29,
        KeyCode::F30,
        KeyCode::F31,
        KeyCode::F32,
        KeyCode::F33,
        KeyCode::F34,
        KeyCode::F35,
    ];

    #[test]
    fn test_no_two_keys_share_a_usage() {
        let mut seen = std::collections::HashMap::new();
        for code in ALL_KEY_CODES {
            if let Some(usage) = keycode_to_hid(code) {
                assert!((0x04..=0xE7).contains(&usage), "{code:?} -> {usage:#x}");
                if let Some(other) = seen.insert(usage, code) {
                    panic!("{code:?} and {other:?} both map to {usage:#x}");
                }
            }
        }
        assert_eq!(seen.len(), 137, "mapped key count changed");
    }

    #[test]
    fn test_unknown_keys_map_to_none() {
        // Fn never reaches the OS on most keyboards; Meta and Hyper are X11
        // leftovers next to Super; media and browser keys live on the
        // Consumer page, not the Keyboard page.
        for code in [
            KeyCode::Fn,
            KeyCode::FnLock,
            KeyCode::Meta,
            KeyCode::Hyper,
            KeyCode::BrowserBack,
            KeyCode::MediaPlayPause,
            KeyCode::LaunchMail,
            KeyCode::F35,
        ] {
            assert_eq!(keycode_to_hid(code), None, "{code:?}");
        }
    }
}
