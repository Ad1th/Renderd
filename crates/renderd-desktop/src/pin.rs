//! The 6-digit pairing PIN.
//!
//! When the Mac allows control from the PC, its host asks every new viewer
//! for a PIN. The host shows the PIN, the user types it on the PC, and the app
//! hands it to the viewer.

/// How many digits a pairing PIN has.
pub const PIN_LENGTH: usize = 6;

/// Environment variable the viewer reads its PIN from.
///
/// The app uses this instead of `--pin`, because a command line can be read
/// by every other user of the computer while the viewer runs.
pub const PIN_ENV: &str = "RENDERD_PIN";

/// Reads a PIN the user typed.
///
/// Spaces and dashes are ignored, so `123 456` and `123-456` both work. A
/// blank field gives `None`: the viewer may already be paired with the host.
///
/// # Errors
/// Returns a sentence for the window when the text is not 6 digits.
pub fn parse_pin(typed: &str) -> Result<Option<String>, String> {
    parse_pin_on(typed, !cfg!(target_os = "macos"))
}

/// Reads a PIN as [`parse_pin`] does. With `general` (off macOS) the host may
/// be any computer, not a Mac, so the error names it that way.
///
/// # Errors
/// Returns a sentence for the window when the text is not 6 digits.
pub fn parse_pin_on(typed: &str, general: bool) -> Result<Option<String>, String> {
    let digits: String = typed
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .collect();
    if digits.is_empty() {
        return Ok(None);
    }
    if digits.len() == PIN_LENGTH && digits.chars().all(|c| c.is_ascii_digit()) {
        Ok(Some(digits))
    } else {
        let host = if general { "other computer" } else { "Mac" };
        Err(format!("The PIN is the 6 digits shown on the {host}."))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn six_digits_are_a_pin() {
        assert_eq!(parse_pin("123456"), Ok(Some("123456".to_string())));
        assert_eq!(parse_pin("000000"), Ok(Some("000000".to_string())));
    }

    #[test]
    fn spaces_and_dashes_are_ignored() {
        assert_eq!(parse_pin(" 123 456 "), Ok(Some("123456".to_string())));
        assert_eq!(parse_pin("123-456"), Ok(Some("123456".to_string())));
    }

    #[test]
    fn a_blank_field_means_no_pin() {
        assert_eq!(parse_pin(""), Ok(None));
        assert_eq!(parse_pin("   "), Ok(None));
    }

    #[test]
    fn anything_else_is_refused() {
        for typed in [
            "12345",
            "1234567",
            "12345a",
            "abcdef",
            "１２３４５６",
            "12 34 5",
        ] {
            let error = parse_pin(typed).unwrap_err();
            assert!(error.contains("6 digits"), "{typed}: {error}");
        }
    }

    #[test]
    fn the_error_names_the_mac_only_on_a_mac() {
        assert_eq!(
            parse_pin_on("123", false).unwrap_err(),
            "The PIN is the 6 digits shown on the Mac."
        );
        assert_eq!(
            parse_pin_on("123", true).unwrap_err(),
            "The PIN is the 6 digits shown on the other computer."
        );
    }
}
