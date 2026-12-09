//! Maps winit physical key codes to USB HID usages on the Keyboard/Keypad
//! page (0x07), the key numbering `KeyEvent.usage` carries to the host.
//!
//! The mapping names the physical key, not the character it types, so the
//! host's keyboard layout decides what comes out.

use winit::keyboard::KeyCode;

/// Returns the HID usage (page 0x07) for a winit physical key code, or `None`
/// for keys the host cannot inject.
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
    fn test_unknown_keys_map_to_none() {
        assert_eq!(keycode_to_hid(KeyCode::Fn), None);
        assert_eq!(keycode_to_hid(KeyCode::Hyper), None);
    }
}
