//! Asking the desktop for the screen through the xdg-desktop-portal.
//!
//! On Wayland an application cannot read the screen by itself: it asks the
//! `ScreenCast` portal, the desktop asks the user, and the portal hands back a
//! `PipeWire` remote and the node carrying the picture.

use std::os::fd::OwnedFd;
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

use ashpd::desktop::screencast::{
    CursorMode, OpenPipeWireRemoteOptions, Screencast, SelectSourcesOptions, SourceType,
    StartCastOptions,
};
use ashpd::desktop::{CreateSessionOptions, PersistMode, ResponseError, Session};
use tokio::sync::oneshot;

use super::token::{RestoreTokens, TokenKind};
use crate::error::HostError;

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

/// Longest the host waits for the user to answer the screen sharing
/// dialog.
const DIALOG_TIMEOUT: Duration = Duration::from_secs(120);

/// A screencast session with the portal, open while the screen is read.
///
/// The desktop stops sharing when the session closes, so the session is
/// kept on a thread of its own until [`PortalSession::close`]. The host
/// asks for the screen from inside its async runtime, which cannot wait
/// on another future, so that thread runs a small runtime and D-Bus
/// connection of its own; a connection outlives neither.
pub struct PortalSession {
    close: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for PortalSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PortalSession")
            .field("open", &self.thread.is_some())
            .finish_non_exhaustive()
    }
}

impl PortalSession {
    /// Asks the desktop for a monitor, or for a virtual monitor when
    /// `want_virtual`, and waits for the user to answer.
    ///
    /// # Errors
    ///
    /// Returns [`HostError::Initialization`] if the portal cannot be
    /// reached, the user turns sharing down, or nobody answers the dialog
    /// within two minutes.
    pub fn open(want_virtual: bool) -> Result<(Self, Grant), HostError> {
        let (close, closed) = oneshot::channel();
        let (granted, grant) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("renderd-portal".into())
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build();
                match runtime {
                    Ok(runtime) => runtime.block_on(serve(want_virtual, &granted, closed)),
                    Err(e) => {
                        let _ = granted.send(Err(format!("could not start its runtime: {e}")));
                    }
                }
            })
            .map_err(|e| {
                HostError::Initialization(format!("could not start the portal thread: {e}"))
            })?;
        let mut session = Self {
            close: Some(close),
            thread: Some(thread),
        };
        tracing::info!("Asking the desktop to share the screen; answer its dialog if one appears");
        let outcome = grant
            .recv_timeout(DIALOG_TIMEOUT)
            .unwrap_or_else(|e| match e {
                mpsc::RecvTimeoutError::Timeout => {
                    Err("nobody answered the screen sharing dialog".into())
                }
                mpsc::RecvTimeoutError::Disconnected => Err("the portal thread stopped".into()),
            });
        match outcome {
            Ok(grant) => Ok((session, grant)),
            Err(e) => {
                session.close();
                Err(HostError::Initialization(format!(
                    "screen sharing portal: {e}"
                )))
            }
        }
    }

    /// Ends the session, which stops the desktop sharing the screen.
    pub fn close(&mut self) {
        if let Some(close) = self.close.take() {
            let _ = close.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for PortalSession {
    fn drop(&mut self) {
        self.close();
    }
}

/// Body of the portal thread: asks for the screen, reports the outcome on
/// `granted`, and keeps the session open until `closed` fires.
async fn serve(
    want_virtual: bool,
    granted: &mpsc::Sender<Result<Grant, String>>,
    mut closed: oneshot::Receiver<()>,
) {
    let screencast = match connect().await {
        Ok(screencast) => screencast,
        Err(e) => {
            let _ = granted.send(Err(format!("could not reach the portal: {e}")));
            return;
        }
    };
    let plan = Plan::for_portal(&screencast, want_virtual).await;
    let tokens = if plan.persist {
        RestoreTokens::for_user()
    } else {
        None
    };
    let mut token = tokens.as_ref().and_then(|tokens| tokens.load(plan.kind));
    // A session takes one request, so asking again needs a new session.
    loop {
        let session = match screencast
            .create_session(CreateSessionOptions::default())
            .await
        {
            Ok(session) => session,
            Err(e) => {
                let _ = granted.send(Err(format!("could not start a session: {e}")));
                return;
            }
        };
        let outcome = tokio::select! {
            outcome = request(&screencast, &session, &plan, token.as_deref()) => outcome,
            // Given up on: closing the session takes the dialog down too.
            _ = &mut closed => {
                end(&session).await;
                return;
            }
        };
        match outcome {
            Ok((grant, fresh)) => {
                if let Some(tokens) = &tokens {
                    keep(tokens, plan.kind, fresh.as_deref());
                }
                let _ = granted.send(Ok(grant));
                let _ = closed.await;
                end(&session).await;
                return;
            }
            Err(e) if token.is_some() && retry_without_token(&e) => {
                tracing::warn!("The saved screen sharing permission failed ({e}); asking again");
                end(&session).await;
                if let Some(tokens) = &tokens {
                    tokens.forget(plan.kind);
                }
                token = None;
            }
            Err(e) => {
                end(&session).await;
                let _ = granted.send(Err(e.to_string()));
                return;
            }
        }
    }
}

/// Keeps the token the portal handed back so the next session skips the
/// dialog. Tokens are single use: when the portal hands back none, the
/// old one is spent and goes too.
fn keep(tokens: &RestoreTokens, kind: TokenKind, fresh: Option<&str>) {
    let Some(token) = fresh else {
        tokens.forget(kind);
        return;
    };
    if let Err(e) = tokens.save(kind, token) {
        tracing::warn!("The desktop will ask about screen sharing again next time: {e}");
    }
}

/// A `ScreenCast` portal on a D-Bus connection of this thread's own.
async fn connect() -> Result<Screencast, ashpd::Error> {
    let connection = ashpd::zbus::Connection::session().await?;
    Screencast::with_connection(connection).await
}

/// Closes `session`. The desktop may have closed it already, when the user
/// stopped sharing, so failing is only worth a debug line.
async fn end(session: &Session<Screencast>) {
    if let Err(e) = session.close().await {
        tracing::debug!("Closing the screencast session: {e}");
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

    #[test]
    fn test_fresh_token_replaces_the_spent_one() {
        let dir =
            std::env::temp_dir().join(format!("renderd-portal-test-{}", uuid::Uuid::new_v4()));
        let tokens = RestoreTokens::new(dir.clone());
        tokens.save(TokenKind::Monitor, "spent").unwrap();
        keep(&tokens, TokenKind::Monitor, Some("fresh"));
        assert_eq!(tokens.load(TokenKind::Monitor).as_deref(), Some("fresh"));
        keep(&tokens, TokenKind::Monitor, None);
        assert_eq!(tokens.load(TokenKind::Monitor), None);
        let _ = std::fs::remove_dir_all(dir);
    }
}
