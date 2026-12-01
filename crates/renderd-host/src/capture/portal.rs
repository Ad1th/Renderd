//! Asking the desktop for the screen through the xdg-desktop-portal.
//!
//! On Wayland an application cannot read the screen by itself: it asks the
//! `ScreenCast` portal, the desktop asks the user, and the portal hands back a
//! `PipeWire` remote and the node carrying the picture.

use ashpd::desktop::screencast::SourceType;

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
}
