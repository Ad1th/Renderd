//! Asking the desktop for the screen through the xdg-desktop-portal.
//!
//! On Wayland an application cannot read the screen by itself: it asks the
//! `ScreenCast` portal, the desktop asks the user, and the portal hands back a
//! `PipeWire` remote and the node carrying the picture.

use std::os::fd::OwnedFd;

use ashpd::desktop::screencast::{
    CursorMode, OpenPipeWireRemoteOptions, Screencast, SelectSourcesOptions, SourceType,
    StartCastOptions,
};
use ashpd::desktop::{PersistMode, ResponseError, Session};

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

/// What to ask this portal for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Plan {
    /// The kind of screen.
    kind: TokenKind,
    /// How to show the cursor, or `None` for the portal's default.
    cursor: Option<CursorMode>,
    /// Whether the portal can keep the user's choice between runs.
    persist: bool,
}

impl Plan {
    /// Reads what the portal offers and picks from it, logging what the
    /// viewer will miss.
    async fn for_portal(screencast: &Screencast, want_virtual: bool) -> Self {
        let sources = screencast
            .available_source_types()
            .await
            .unwrap_or(SourceType::MONITOR);
        let kind = source_kind(sources, want_virtual);
        if want_virtual && kind == TokenKind::Monitor {
            tracing::warn!(
                "This desktop cannot create a virtual monitor for extend mode; \
                 sharing an existing monitor instead"
            );
        }
        // Version 1 portals have no cursor modes and fail the property.
        let cursors = screencast
            .available_cursor_modes()
            .await
            .unwrap_or_default();
        let cursor = cursor_mode(cursors);
        if cursor.is_none() {
            tracing::warn!("The portal cannot draw the cursor into the picture");
        }
        Self {
            kind,
            cursor,
            persist: persists(screencast.version()),
        }
    }
}

/// The screen the portal granted.
#[derive(Debug)]
pub struct Grant {
    /// The `PipeWire` remote to read the screen from.
    pub remote: OwnedFd,
    /// The node on that remote carrying the picture.
    pub node_id: u32,
    /// The kind of screen granted.
    pub kind: TokenKind,
}

/// Asks the portal for the screen in `session`, offering `token` to skip
/// the dialog, and returns the grant with the token for next time.
///
/// This waits for the user to answer the dialog when the portal shows
/// one.
async fn request(
    screencast: &Screencast,
    session: &Session<Screencast>,
    plan: &Plan,
    token: Option<&str>,
) -> Result<(Grant, Option<String>), ashpd::Error> {
    let mut sources = SelectSourcesOptions::default()
        .set_sources(source_type(plan.kind))
        .set_multiple(false)
        .set_cursor_mode(plan.cursor);
    if plan.persist {
        sources = sources
            .set_persist_mode(PersistMode::ExplicitlyRevoked)
            .set_restore_token(token);
    }
    screencast
        .select_sources(session, sources)
        .await?
        .response()?;
    let streams = screencast
        .start(session, None, StartCastOptions::default())
        .await?
        .response()?;
    // A grant with nothing to read is no better than a refused one.
    let stream = streams
        .streams()
        .first()
        .ok_or(ashpd::Error::Response(ResponseError::Other))?;
    let remote = screencast
        .open_pipe_wire_remote(session, OpenPipeWireRemoteOptions::default())
        .await?;
    tracing::info!(
        node = stream.pipe_wire_node_id(),
        size = ?stream.size(),
        kind = ?plan.kind,
        "The desktop is sharing the screen"
    );
    let grant = Grant {
        remote,
        node_id: stream.pipe_wire_node_id(),
        kind: plan.kind,
    };
    Ok((grant, streams.restore_token().map(ToOwned::to_owned)))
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
