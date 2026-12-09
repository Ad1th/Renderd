//! Asking the desktop for the screen through the xdg-desktop-portal.
//!
//! On Wayland an application cannot read the screen by itself: it asks the
//! `ScreenCast` portal, the desktop asks the user, and the portal hands back a
//! `PipeWire` remote and the node carrying the picture.
//!
//! With remote input on, the host asks the `RemoteDesktop` portal instead,
//! for the keyboard and pointer with the screen in one session, so the user
//! answers one dialog. The session then also carries the viewer's input,
//! which the portal thread replays for [`crate::input::linux`].

use std::future::Future;
use std::os::fd::OwnedFd;
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

use ashpd::desktop::remote_desktop::{
    Axis, DeviceType, KeyState, NotifyKeyboardKeycodeOptions, NotifyPointerAxisDiscreteOptions,
    NotifyPointerAxisOptions, NotifyPointerButtonOptions, NotifyPointerMotionAbsoluteOptions,
    RemoteDesktop, SelectDevicesOptions, StartOptions,
};
use ashpd::desktop::screencast::{
    CursorMode, OpenPipeWireRemoteOptions, Screencast, SelectSourcesOptions, SourceType,
    StartCastOptions, Stream,
};
use ashpd::desktop::{CreateSessionOptions, PersistMode, ResponseError, Session, SessionPortal};
use tokio::sync::mpsc::unbounded_channel;
use tokio::sync::oneshot;

use super::token::{RestoreTokens, TokenKind};
use crate::error::HostError;
use crate::input::linux::{self as input, PortalInput, PortalRequest, ScrollAxis};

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

/// The devices remote input needs from the `RemoteDesktop` portal.
pub const INPUT_DEVICES: DeviceType = DeviceType::KEYBOARD.union(DeviceType::POINTER);

/// Whether a `RemoteDesktop` portal offering `available` device types can
/// take the viewer's keyboard and pointer.
#[must_use]
pub const fn offers_input(available: DeviceType) -> bool {
    available.contains(INPUT_DEVICES)
}

/// Whether a `RemoteDesktop` portal of this interface `version` can keep
/// the user's choice between runs: it came with version 2.
#[must_use]
pub const fn remote_desktop_persists(version: u32) -> bool {
    version >= 2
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
    /// The stream's logical size, where the portal reported one.
    pub size: Option<(i32, i32)>,
    /// Whether the user granted the keyboard and pointer with the screen.
    /// Always `false` for a plain screencast.
    pub input: bool,
}

impl Grant {
    /// The grant for `stream`, read from `remote`.
    fn new(remote: OwnedFd, stream: &Stream, kind: TokenKind, input: bool) -> Self {
        tracing::info!(
            node = stream.pipe_wire_node_id(),
            size = ?stream.size(),
            ?kind,
            input,
            "The desktop is sharing the screen"
        );
        Self {
            remote,
            node_id: stream.pipe_wire_node_id(),
            kind,
            size: stream.size(),
            input,
        }
    }
}

/// The options to pick the screen with. A `RemoteDesktop` session keeps the
/// user's choice through its own device selection, so persisting is left
/// out of its sources (the portal refuses it there).
fn sources_options(plan: &Plan, token: Option<&str>, remote_desktop: bool) -> SelectSourcesOptions {
    let sources = SelectSourcesOptions::default()
        .set_sources(source_type(plan.kind))
        .set_multiple(false)
        .set_cursor_mode(plan.cursor);
    if plan.persist && !remote_desktop {
        sources
            .set_persist_mode(PersistMode::ExplicitlyRevoked)
            .set_restore_token(token)
    } else {
        sources
    }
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
    screencast
        .select_sources(session, sources_options(plan, token, false))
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
    let grant = Grant::new(remote, stream, plan.kind, false);
    Ok((grant, streams.restore_token().map(ToOwned::to_owned)))
}

/// Asks the `RemoteDesktop` portal for the keyboard, the pointer and the
/// screen in `session`, all in one dialog, offering `token` to skip it.
///
/// The devices are picked first, then the screen on the same session
/// through the screencast portal, then one start shows the dialog.
async fn request_remote(
    remote_desktop: &RemoteDesktop,
    screencast: &Screencast,
    session: &Session<RemoteDesktop>,
    plan: &Plan,
    token: Option<&str>,
) -> Result<(Grant, Option<String>), ashpd::Error> {
    let mut devices = SelectDevicesOptions::default().set_devices(INPUT_DEVICES);
    if plan.persist {
        devices = devices
            .set_persist_mode(PersistMode::ExplicitlyRevoked)
            .set_restore_token(token);
    }
    remote_desktop
        .select_devices(session, devices)
        .await?
        .response()?;
    screencast
        .select_sources(session, sources_options(plan, token, true))
        .await?
        .response()?;
    let selected = remote_desktop
        .start(session, None, StartOptions::default())
        .await?
        .response()?;
    let stream = selected
        .streams()
        .first()
        .ok_or(ashpd::Error::Response(ResponseError::Other))?;
    let remote = screencast
        .open_pipe_wire_remote(session, OpenPipeWireRemoteOptions::default())
        .await?;
    let input = offers_input(selected.devices());
    if !input {
        tracing::warn!(
            devices = ?selected.devices(),
            "The desktop shares the screen but not the keyboard and pointer; remote input is off"
        );
    }
    let grant = Grant::new(remote, stream, plan.kind, input);
    Ok((grant, selected.restore_token().map(ToOwned::to_owned)))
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
    /// `want_virtual`, and waits for the user to answer. With `want_input`
    /// it asks for the keyboard and pointer too, through the
    /// `RemoteDesktop` portal; a desktop without one shares the screen
    /// only, and [`Grant::input`] says which happened.
    ///
    /// # Errors
    ///
    /// Returns [`HostError::Initialization`] if the portal cannot be
    /// reached, the user turns sharing down, or nobody answers the dialog
    /// within two minutes.
    pub fn open(want_virtual: bool, want_input: bool) -> Result<(Self, Grant), HostError> {
        let (close, closed) = oneshot::channel();
        let (granted, grant) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("renderd-portal".into())
            .spawn(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build();
                match runtime {
                    Ok(runtime) => {
                        runtime.block_on(serve(want_virtual, want_input, &granted, closed));
                    }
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

/// Body of the portal thread: asks for the screen, with the keyboard and
/// pointer when `want_input`, reports the outcome on `granted`, and keeps
/// the session open until `closed` fires.
async fn serve(
    want_virtual: bool,
    want_input: bool,
    granted: &mpsc::Sender<Result<Grant, String>>,
    mut closed: oneshot::Receiver<()>,
) {
    let connection = match ashpd::zbus::Connection::session().await {
        Ok(connection) => connection,
        Err(e) => {
            let _ = granted.send(Err(format!("could not reach the portal: {e}")));
            return;
        }
    };
    let screencast = match Screencast::with_connection(connection.clone()).await {
        Ok(screencast) => screencast,
        Err(e) => {
            let _ = granted.send(Err(format!("could not reach the portal: {e}")));
            return;
        }
    };
    let mut plan = Plan::for_portal(&screencast, want_virtual).await;
    if want_input {
        match remote_desktop(connection).await {
            Ok(remote_desktop) => {
                plan.persist = remote_desktop_persists(remote_desktop.version());
                let asker = RemoteAsk {
                    remote_desktop: &remote_desktop,
                    screencast: &screencast,
                    plan,
                };
                if let Some((session, grant)) = obtain(&asker, granted, &mut closed).await {
                    serve_input(&remote_desktop, &session, grant, granted, &mut closed).await;
                    end(&session).await;
                }
                return;
            }
            Err(e) => tracing::warn!(
                "Remote input is unavailable: {e}. Sharing the screen without the keyboard and pointer"
            ),
        }
    }
    let asker = ScreencastAsk {
        screencast: &screencast,
        plan,
    };
    if let Some((session, grant)) = obtain(&asker, granted, &mut closed).await {
        let _ = granted.send(Ok(grant));
        let _ = closed.await;
        end(&session).await;
    }
}

/// The `RemoteDesktop` portal on `connection`, when it can take a keyboard
/// and pointer.
async fn remote_desktop(connection: ashpd::zbus::Connection) -> Result<RemoteDesktop, String> {
    let remote_desktop = RemoteDesktop::with_connection(connection)
        .await
        .map_err(|e| format!("the desktop has no Remote Desktop portal ({e})"))?;
    let devices = remote_desktop
        .available_device_types()
        .await
        .map_err(|e| format!("the Remote Desktop portal did not say what it offers ({e})"))?;
    if offers_input(devices) {
        Ok(remote_desktop)
    } else {
        Err(format!(
            "the Remote Desktop portal offers {devices:?}, not both keyboard and pointer"
        ))
    }
}

/// One way of asking the desktop for the screen: a plain screencast or a
/// remote desktop session.
trait Ask: Sync {
    /// The portal the session belongs to.
    type Portal: SessionPortal + Send + Sync;
    /// The kind of screen asked for.
    fn kind(&self) -> TokenKind;
    /// Whether the portal can keep the user's choice between runs.
    fn persists(&self) -> bool;
    /// The saved tokens this way of asking uses.
    fn tokens(&self) -> Option<RestoreTokens>;
    /// Opens a session to ask in.
    fn create(&self) -> impl Future<Output = Result<Session<Self::Portal>, ashpd::Error>> + Send;
    /// Asks for the screen in `session`, offering `token`.
    fn request(
        &self,
        session: &Session<Self::Portal>,
        token: Option<&str>,
    ) -> impl Future<Output = Result<(Grant, Option<String>), ashpd::Error>> + Send;
}

/// Asking the screencast portal for the screen alone.
struct ScreencastAsk<'a> {
    screencast: &'a Screencast,
    plan: Plan,
}

impl Ask for ScreencastAsk<'_> {
    type Portal = Screencast;
    fn kind(&self) -> TokenKind {
        self.plan.kind
    }
    fn persists(&self) -> bool {
        self.plan.persist
    }
    fn tokens(&self) -> Option<RestoreTokens> {
        RestoreTokens::for_user()
    }
    async fn create(&self) -> Result<Session<Screencast>, ashpd::Error> {
        self.screencast
            .create_session(CreateSessionOptions::default())
            .await
    }
    async fn request(
        &self,
        session: &Session<Screencast>,
        token: Option<&str>,
    ) -> Result<(Grant, Option<String>), ashpd::Error> {
        request(self.screencast, session, &self.plan, token).await
    }
}

/// Asking the remote desktop portal for the keyboard, pointer and screen.
struct RemoteAsk<'a> {
    remote_desktop: &'a RemoteDesktop,
    screencast: &'a Screencast,
    plan: Plan,
}

impl Ask for RemoteAsk<'_> {
    type Portal = RemoteDesktop;
    fn kind(&self) -> TokenKind {
        self.plan.kind
    }
    fn persists(&self) -> bool {
        self.plan.persist
    }
    fn tokens(&self) -> Option<RestoreTokens> {
        RestoreTokens::for_user().map(RestoreTokens::remote_desktop)
    }
    async fn create(&self) -> Result<Session<RemoteDesktop>, ashpd::Error> {
        self.remote_desktop
            .create_session(CreateSessionOptions::default())
            .await
    }
    async fn request(
        &self,
        session: &Session<RemoteDesktop>,
        token: Option<&str>,
    ) -> Result<(Grant, Option<String>), ashpd::Error> {
        request_remote(
            self.remote_desktop,
            self.screencast,
            session,
            &self.plan,
            token,
        )
        .await
    }
}

/// Asks the desktop the way `ask` says, with the saved token first and
/// without it if the portal no longer takes it, and keeps the token the
/// portal hands back.
///
/// Returns the open session and its grant. A failure is reported on
/// `granted` and gives `None`, as does `closed` firing while the dialog is
/// up.
async fn obtain<A: Ask>(
    ask: &A,
    granted: &mpsc::Sender<Result<Grant, String>>,
    closed: &mut oneshot::Receiver<()>,
) -> Option<(Session<A::Portal>, Grant)> {
    let kind = ask.kind();
    let tokens = if ask.persists() { ask.tokens() } else { None };
    let mut token = tokens.as_ref().and_then(|tokens| tokens.load(kind));
    // A session takes one request, so asking again needs a new session.
    loop {
        let session = match ask.create().await {
            Ok(session) => session,
            Err(e) => {
                let _ = granted.send(Err(format!("could not start a session: {e}")));
                return None;
            }
        };
        let outcome = tokio::select! {
            outcome = ask.request(&session, token.as_deref()) => outcome,
            // Given up on: closing the session takes the dialog down too.
            _ = &mut *closed => {
                end(&session).await;
                return None;
            }
        };
        match outcome {
            Ok((grant, fresh)) => {
                if let Some(tokens) = &tokens {
                    keep(tokens, kind, fresh.as_deref());
                }
                return Some((session, grant));
            }
            Err(e) if token.is_some() && retry_without_token(&e) => {
                tracing::warn!("The saved screen sharing permission failed ({e}); asking again");
                end(&session).await;
                if let Some(tokens) = &tokens {
                    tokens.forget(kind);
                }
                token = None;
            }
            Err(e) => {
                end(&session).await;
                let _ = granted.send(Err(e.to_string()));
                return None;
            }
        }
    }
}

/// How long smooth scrolling may pause before the host tells the desktop
/// the scroll ended, as lifting the fingers off a touchpad would. Kinetic
/// scrolling and scroll snapping wait for that.
const SCROLL_QUIET: Duration = Duration::from_millis(120);

/// Shares the granted screen and replays the viewer's input on `session`
/// until `closed` fires.
///
/// The input handle is published before the grant is reported, so the
/// host finds it as soon as capture has started, and withdrawn before the
/// session closes.
async fn serve_input(
    remote_desktop: &RemoteDesktop,
    session: &Session<RemoteDesktop>,
    grant: Grant,
    granted: &mpsc::Sender<Result<Grant, String>>,
    closed: &mut oneshot::Receiver<()>,
) {
    let (requests, mut inbox) = unbounded_channel();
    let node = grant.node_id;
    let published = input::publish(PortalInput {
        requests,
        size: grant.size,
        granted: grant.input,
    });
    let _ = granted.send(Ok(grant));
    let mut replay = Replay {
        remote_desktop,
        session,
        node,
        scrolling: false,
        failed: false,
    };
    loop {
        let first = tokio::select! {
            _ = &mut *closed => break,
            request = inbox.recv() => {
                // The registry holds the sender while the session is open,
                // so the inbox only closes once input is withdrawn.
                let Some(request) = request else {
                    let _ = (&mut *closed).await;
                    break;
                };
                request
            }
            () = tokio::time::sleep(SCROLL_QUIET), if replay.scrolling => {
                replay.finish_scroll().await;
                continue;
            }
        };
        let mut batch = vec![first];
        while let Ok(request) = inbox.try_recv() {
            batch.push(request);
        }
        for request in input::coalesce(batch) {
            replay.perform(request).await;
        }
    }
    input::withdraw(published);
    // The viewer's last releases may still be queued: replay them before
    // the session closes, so nothing it held stays down.
    let mut rest = Vec::new();
    while let Ok(request) = inbox.try_recv() {
        rest.push(request);
    }
    for request in input::coalesce(rest) {
        replay.perform(request).await;
    }
    if replay.scrolling {
        replay.finish_scroll().await;
    }
}

/// Replays requests on a remote desktop session.
struct Replay<'a> {
    remote_desktop: &'a RemoteDesktop,
    session: &'a Session<RemoteDesktop>,
    /// The `PipeWire` node pointer positions are relative to.
    node: u32,
    /// Whether smooth scrolling is under way and not yet finished.
    scrolling: bool,
    /// Whether a call has failed, so later failures are quieter.
    failed: bool,
}

impl Replay<'_> {
    /// Makes the portal call for `request`.
    async fn perform(&mut self, request: PortalRequest) {
        let rd = self.remote_desktop;
        let session = self.session;
        if self.scrolling && !matches!(request, PortalRequest::Axis { .. }) {
            self.finish_scroll().await;
        }
        let outcome = match request {
            PortalRequest::Motion { x, y } => {
                rd.notify_pointer_motion_absolute(
                    session,
                    self.node,
                    x,
                    y,
                    NotifyPointerMotionAbsoluteOptions::default(),
                )
                .await
            }
            PortalRequest::Button { code, pressed } => {
                rd.notify_pointer_button(
                    session,
                    code,
                    key_state(pressed),
                    NotifyPointerButtonOptions::default(),
                )
                .await
            }
            PortalRequest::Key { code, pressed } => {
                rd.notify_keyboard_keycode(
                    session,
                    code,
                    key_state(pressed),
                    NotifyKeyboardKeycodeOptions::default(),
                )
                .await
            }
            PortalRequest::Axis { dx, dy } => {
                self.scrolling = true;
                rd.notify_pointer_axis(
                    session,
                    dx,
                    dy,
                    NotifyPointerAxisOptions::default().set_finish(false),
                )
                .await
            }
            PortalRequest::AxisDiscrete { axis, steps } => {
                rd.notify_pointer_axis_discrete(
                    session,
                    portal_axis(axis),
                    steps,
                    NotifyPointerAxisDiscreteOptions::default(),
                )
                .await
            }
        };
        self.report(outcome);
    }

    /// Ends the smooth scroll under way.
    async fn finish_scroll(&mut self) {
        self.scrolling = false;
        let outcome = self
            .remote_desktop
            .notify_pointer_axis(
                self.session,
                0.0,
                0.0,
                NotifyPointerAxisOptions::default().set_finish(true),
            )
            .await;
        self.report(outcome);
    }

    /// Logs a failed call: the first as a warning, later ones quietly, so a
    /// session the desktop ended does not flood the log.
    fn report(&mut self, outcome: Result<(), ashpd::Error>) {
        if let Err(e) = outcome {
            if self.failed {
                tracing::debug!("Remote input call failed: {e}");
            } else {
                self.failed = true;
                tracing::warn!("The desktop refused remote input: {e}");
            }
        }
    }
}

/// The portal's key state for a press or release.
const fn key_state(pressed: bool) -> KeyState {
    if pressed {
        KeyState::Pressed
    } else {
        KeyState::Released
    }
}

/// The portal's discrete scroll axis.
const fn portal_axis(axis: ScrollAxis) -> Axis {
    match axis {
        ScrollAxis::Vertical => Axis::Vertical,
        ScrollAxis::Horizontal => Axis::Horizontal,
    }
}

/// Longest the host waits to learn whether the desktop offers remote input.
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Whether this desktop offers a `RemoteDesktop` portal that can take the
/// keyboard and pointer, with an actionable reason when it does not.
///
/// The host asks before it shares the screen, to tell the viewer whether
/// input is on. Like [`PortalSession::open`] it asks on a thread of its
/// own, since the caller may be inside the async runtime.
///
/// # Errors
///
/// Returns why remote input cannot work on this desktop.
pub fn probe_remote_desktop() -> Result<(), String> {
    let (answer, answered) = mpsc::channel();
    std::thread::Builder::new()
        .name("renderd-portal-probe".into())
        .spawn(move || {
            let outcome = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| format!("could not start its runtime: {e}"))
                .and_then(|runtime| {
                    runtime.block_on(async {
                        let connection = ashpd::zbus::Connection::session()
                            .await
                            .map_err(|e| format!("no D-Bus session bus ({e})"))?;
                        remote_desktop(connection).await.map(drop)
                    })
                });
            let _ = answer.send(outcome);
        })
        .map_err(|e| format!("could not ask the portal: {e}"))?;
    answered
        .recv_timeout(PROBE_TIMEOUT)
        .unwrap_or_else(|_| Err("the portal did not answer".into()))
        .map_err(|e| format!("{e}: {}", input::NO_PORTAL_HELP))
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

/// Closes `session`. The desktop may have closed it already, when the user
/// stopped sharing, so failing is only worth a debug line.
async fn end<P: SessionPortal + Sync>(session: &Session<P>) {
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
    fn test_input_needs_both_keyboard_and_pointer() {
        assert!(offers_input(DeviceType::all()));
        assert!(offers_input(DeviceType::KEYBOARD | DeviceType::POINTER));
        assert!(!offers_input(DeviceType::KEYBOARD));
        assert!(!offers_input(DeviceType::POINTER | DeviceType::TOUCHSCREEN));
        assert!(!offers_input(DeviceType::empty()));
    }

    #[test]
    fn test_remote_desktop_choice_persists_from_version_two() {
        assert!(!remote_desktop_persists(1));
        assert!(remote_desktop_persists(2));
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
