//! Asking the desktop for the screen through the xdg-desktop-portal.
//!
//! On Wayland an application cannot read the screen by itself: it asks the
//! `ScreenCast` portal, the desktop asks the user, and the portal hands back a
//! `PipeWire` remote and the node carrying the picture.

use ashpd::desktop::screencast::{CursorMode, SourceType};
use ashpd::desktop::ResponseError;

use super::token::TokenKind;

/// The kind of screen to ask for, given the source types the portal
/// offers. Extend mode wants a virtual monitor the compositor creates for
/// the session; a desktop that cannot make one gets the monitor instead,
/// so the viewer still sees something.
#[must_use]
pub const fn source_kind(available: SourceType, want_virtual: bool) -> TokenKind {
    if want_virtual && available.contains(SourceType::VIRTUAL) {
        TokenKind::Virtual
    } else {
        TokenKind::Monitor
    }
}

/// The portal's source type for a kind of screen.
#[must_use]
pub const fn source_type(kind: TokenKind) -> SourceType {
    match kind {
        TokenKind::Monitor => SourceType::MONITOR,
        TokenKind::Virtual => SourceType::VIRTUAL,
    }
}

/// How the cursor should appear: drawn into the picture when the portal
/// can, since the viewer has no cursor of its own to draw. Otherwise the
/// portal's default, which leaves it out.
#[must_use]
pub const fn cursor_mode(available: CursorMode) -> Option<CursorMode> {
    if available.contains(CursorMode::EMBEDDED) {
        Some(CursorMode::EMBEDDED)
    } else {
        None
    }
}

/// Whether a portal of this interface `version` can keep the user's choice
/// between runs: restore tokens and persist modes came with version 4.
#[must_use]
pub const fn persists(version: u32) -> bool {
    version >= 4
}

/// Whether a request that failed with a saved token is worth asking again
/// without it. A token the portal no longer accepts can fail a request,
/// but the user turning the dialog down is an answer, not a stale token.
#[must_use]
pub const fn retry_without_token(error: &ashpd::Error) -> bool {
    !matches!(error, ashpd::Error::Response(ResponseError::Cancelled))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_mirror_asks_for_a_monitor() {
        let all = SourceType::MONITOR | SourceType::WINDOW | SourceType::VIRTUAL;
        assert_eq!(source_kind(all, false), TokenKind::Monitor);
        assert_eq!(source_type(TokenKind::Monitor), SourceType::MONITOR);
    }

    #[test]
    fn test_extend_asks_for_a_virtual_monitor_when_offered() {
        let all = SourceType::MONITOR | SourceType::VIRTUAL;
        assert_eq!(source_kind(all, true), TokenKind::Virtual);
        assert_eq!(source_type(TokenKind::Virtual), SourceType::VIRTUAL);
    }

    #[test]
    fn test_extend_falls_back_to_a_monitor() {
        let monitors = SourceType::MONITOR | SourceType::WINDOW;
        assert_eq!(source_kind(monitors, true), TokenKind::Monitor);
        assert_eq!(source_kind(SourceType::empty(), true), TokenKind::Monitor);
    }

    #[test]
    fn test_cursor_is_drawn_into_the_picture_when_possible() {
        let all = CursorMode::HIDDEN | CursorMode::EMBEDDED | CursorMode::METADATA;
        assert_eq!(cursor_mode(all), Some(CursorMode::EMBEDDED));
        assert_eq!(cursor_mode(CursorMode::HIDDEN | CursorMode::METADATA), None);
        assert_eq!(cursor_mode(CursorMode::empty()), None);
    }

    #[test]
    fn test_choice_persists_from_version_four() {
        assert!(!persists(1));
        assert!(!persists(3));
        assert!(persists(4));
        assert!(persists(5));
    }

    #[test]
    fn test_only_a_refused_dialog_is_not_retried() {
        let cancelled = ashpd::Error::Response(ResponseError::Cancelled);
        assert!(!retry_without_token(&cancelled));
        let other = ashpd::Error::Response(ResponseError::Other);
        assert!(retry_without_token(&other));
        assert!(retry_without_token(&ashpd::Error::NoResponse));
    }
}
