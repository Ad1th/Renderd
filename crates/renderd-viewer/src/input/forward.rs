//! Turns local window input into [`InputEvent`]s for the host.
//!
//! # Channel
//!
//! Events go from the UI thread to the Stream 0 writer task through one
//! unbounded channel, so their order is kept: a button press can never pass
//! the pointer move before it. Pointer moves alone are capped at
//! [`MAX_QUEUED_MOVES`] waiting in the channel; past that a move is dropped,
//! since a newer one follows. Buttons, keys, scrolls and `ReleaseAll` are
//! never dropped, and sending never blocks the UI thread.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use renderd_proto::generated::renderd::{
    input_event::Event, InputEvent, KeyEvent, MouseButton, PointerButton, PointerMove, ReleaseAll,
    Scroll,
};
use tokio::sync::mpsc;
use winit::event::{ElementState, MouseButton as WinitButton, MouseScrollDelta, WindowEvent};
use winit::keyboard::{KeyCode, PhysicalKey};

use super::coalesce::PointerCoalescer;
use super::geometry::{picture_rect, to_normalized, to_normalized_clamped, PictureRect};
use super::held::HeldInputs;
use super::keymap::keycode_to_hid;

/// The most pointer moves that may wait in the channel at once.
pub const MAX_QUEUED_MOVES: usize = 512;

/// Creates a linked [`InputSink`] (UI thread) and [`InputSource`] (writer task).
#[must_use]
pub fn input_channel() -> (InputSink, InputSource) {
    let (tx, rx) = mpsc::unbounded_channel();
    let queued_moves = Arc::new(AtomicUsize::new(0));
    (
        InputSink {
            tx,
            queued_moves: queued_moves.clone(),
        },
        InputSource { rx, queued_moves },
    )
}

/// The UI thread's end of the input channel.
#[derive(Clone, Debug)]
pub struct InputSink {
    tx: mpsc::UnboundedSender<InputEvent>,
    queued_moves: Arc<AtomicUsize>,
}

impl InputSink {
    /// Queues `event`. A pointer move is dropped when [`MAX_QUEUED_MOVES`]
    /// are already waiting. Returns `false` when the event was not queued.
    #[must_use = "a dropped move or a closed channel is reported here"]
    pub fn send(&self, event: InputEvent) -> bool {
        let is_move = matches!(event.event, Some(Event::PointerMove(_)));
        if is_move && self.queued_moves.fetch_add(1, Ordering::AcqRel) >= MAX_QUEUED_MOVES {
            self.queued_moves.fetch_sub(1, Ordering::AcqRel);
            return false;
        }
        if self.tx.send(event).is_err() {
            if is_move {
                self.queued_moves.fetch_sub(1, Ordering::AcqRel);
            }
            return false;
        }
        true
    }

    /// Whether both ends belong to the same channel.
    #[must_use]
    pub fn same_channel(&self, other: &Self) -> bool {
        self.tx.same_channel(&other.tx)
    }

    /// Whether the writer task has gone.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.tx.is_closed()
    }
}

/// The writer task's end of the input channel.
#[derive(Debug)]
pub struct InputSource {
    rx: mpsc::UnboundedReceiver<InputEvent>,
    queued_moves: Arc<AtomicUsize>,
}

impl InputSource {
    /// The next event, or `None` once every [`InputSink`] is gone.
    pub async fn recv(&mut self) -> Option<InputEvent> {
        let event = self.rx.recv().await?;
        self.taken(&event);
        Some(event)
    }

    /// The next event if one is waiting.
    pub fn try_recv(&mut self) -> Option<InputEvent> {
        let event = self.rx.try_recv().ok()?;
        self.taken(&event);
        Some(event)
    }

    fn taken(&self, event: &InputEvent) {
        if matches!(event.event, Some(Event::PointerMove(_))) {
            self.queued_moves.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

/// What the network task tells the UI thread about the current session.
#[derive(Clone, Debug, Default)]
pub struct SessionInput {
    /// Where input goes, `None` when the host does not take input or no
    /// session is up.
    pub sink: Option<InputSink>,
    /// The session size from `SessionConfig` (`width`, `height`). It stays
    /// fixed for the session, unlike the decoded size, which follows
    /// adaptive resolution.
    pub picture: Option<(u32, u32)>,
    /// Where files dropped on the window go, `None` when file transfer is
    /// off for the session or no session is up.
    pub files: Option<crate::network::files::DropSender>,
}

/// Hands [`SessionInput`] from the network task to the UI thread, which
/// reads it when woken.
#[derive(Clone, Debug, Default)]
pub struct SessionLink(Arc<Mutex<SessionInput>>);

impl SessionLink {
    /// Publishes the session's input state.
    pub fn set(&self, input: SessionInput) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = input;
    }

    /// The latest published state.
    #[must_use]
    pub fn get(&self) -> SessionInput {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

/// Whether this key press is a local macOS shortcut.
#[must_use]
pub const fn is_local_shortcut(code: KeyCode, command: bool, macos: bool) -> bool {
    matches!(code, KeyCode::KeyQ) && command && macos
}

/// Whether winit reports Caps Lock as its lock state (Pressed when it turns
/// on, Released when it turns off) instead of one Pressed and one Released
/// per tap. macOS does the former.
#[cfg(target_os = "macos")]
const CAPS_EVENTS_ARE_STATE: bool = true;
#[cfg(not(target_os = "macos"))]
const CAPS_EVENTS_ARE_STATE: bool = false;

/// The Caps Lock key states to send for one winit Caps Lock event.
///
/// The host gets Caps Lock as a press followed by a release for every
/// toggle, whatever the viewer's OS. Where winit gives a Pressed and a
/// Released per tap, each event goes as it is. Where winit's events are the
/// lock state (`caps_events_are_state`), every event, Pressed or Released,
/// is one tap and goes as a press then a release.
#[must_use]
pub const fn caps_lock_states(pressed: bool, caps_events_are_state: bool) -> &'static [bool] {
    if caps_events_are_state {
        &[true, false]
    } else if pressed {
        &[true]
    } else {
        &[false]
    }
}

/// Maps a winit mouse button to the protocol's, `None` for buttons the
/// protocol has no name for.
#[must_use]
pub const fn map_button(button: WinitButton) -> Option<MouseButton> {
    match button {
        WinitButton::Left => Some(MouseButton::Left),
        WinitButton::Right => Some(MouseButton::Right),
        WinitButton::Middle => Some(MouseButton::Middle),
        WinitButton::Back => Some(MouseButton::Back),
        WinitButton::Forward => Some(MouseButton::Forward),
        WinitButton::Other(_) => None,
    }
}

#[derive(Default)]
struct ShortcutState {
    macos_shortcuts: bool,
    command_down: bool,
    caps_events_are_state: bool,
}

/// Window input to host [`InputEvent`]s, on the UI thread.
///
/// Inert until [`attach`](Self::attach) gets a sink, which the app does only
/// when the host's `SessionConfig.input_enabled` is true.
pub struct InputForwarder {
    sink: Option<InputSink>,
    held: HeldInputs,
    /// Buttons sent as pressed and not yet released. While any is down a
    /// drag may leave the picture, and its moves are clamped to the edge.
    buttons_down: u32,
    coalescer: PointerCoalescer,
    shortcuts: ShortcutState,
    cursor_inside: bool,
    /// A move went into the coalescer and has not come out yet.
    move_pending: bool,
    /// The last cursor position in window pixels, `None` once it left.
    cursor: Option<(f64, f64)>,
    /// Whether the window has keyboard focus, or was clicked into since it
    /// lost it. Moves go to the host only then, so hovering over a window
    /// in the background does not move the host's pointer.
    focused: bool,
    window: (u32, u32),
    /// The decoded picture size, which sets where the picture sits.
    picture: (u32, u32),
    /// The session size from `SessionConfig`, which precise scroll is
    /// measured in. `None` until a session gives one.
    session: Option<(u32, u32)>,
    rect: PictureRect,
}

impl Default for InputForwarder {
    fn default() -> Self {
        Self::new()
    }
}

impl InputForwarder {
    /// A forwarder with no session.
    #[must_use]
    pub fn new() -> Self {
        let window = (1, 1);
        let picture = (1, 1);
        Self {
            sink: None,
            held: HeldInputs::default(),
            buttons_down: 0,
            coalescer: PointerCoalescer::default(),
            shortcuts: ShortcutState {
                caps_events_are_state: CAPS_EVENTS_ARE_STATE,
                macos_shortcuts: cfg!(target_os = "macos"),
                command_down: false,
            },
            cursor_inside: false,
            move_pending: false,
            cursor: None,
            focused: false,
            window,
            picture,
            session: None,
            rect: picture_rect(window, picture),
        }
    }

    /// Whether input goes to a host now.
    #[must_use]
    pub const fn is_enabled(&self) -> bool {
        self.sink.is_some()
    }

    /// Starts sending to `sink`, or stops with `None`. A new session starts
    /// with nothing held.
    pub fn attach(&mut self, sink: Option<InputSink>) {
        if let (Some(old), Some(new)) = (&self.sink, &sink) {
            if old.same_channel(new) {
                return;
            }
        }
        self.release_all();
        self.held.clear();
        self.buttons_down = 0;
        self.coalescer = PointerCoalescer::default();
        self.move_pending = false;
        match (&self.sink, &sink) {
            (None, Some(_)) => tracing::info!("Mouse and keyboard go to the host"),
            (Some(_), None) => tracing::info!("Mouse and keyboard stay on this computer"),
            _ => {}
        }
        self.sink = sink;
    }

    /// Feeds one window event to the forwarder. Events it does not use are
    /// ignored, so the app can pass every event through.
    pub fn handle_window_event(&mut self, event: &WindowEvent, now: Instant) -> bool {
        match event {
            WindowEvent::CursorMoved { position, .. } => {
                self.on_cursor_moved((position.x, position.y), now);
            }
            WindowEvent::CursorLeft { .. } => self.on_cursor_left(),
            WindowEvent::MouseInput { state, button, .. } => {
                self.on_mouse_button(*button, *state == ElementState::Pressed);
            }
            WindowEvent::MouseWheel { delta, .. } => self.on_scroll(*delta),
            // Synthetic key events are winit's guesses at keys held while
            // focus changed: presses the host never saw and releases that
            // focus loss already covers with ReleaseAll.
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } => {
                if self.on_key(
                    event.physical_key,
                    event.state == ElementState::Pressed,
                    event.repeat,
                ) {
                    return true;
                }
            }
            WindowEvent::ModifiersChanged(modifiers) => {
                self.shortcuts.command_down = modifiers.state().super_key();
            }
            WindowEvent::Focused(focused) => self.on_focus(*focused),
            _ => {}
        }
        false
    }

    /// The cursor moved to `pos` in window pixels. The move goes to the
    /// host only while the window is focused (see
    /// [`on_focus`](Self::on_focus)); the position is kept either way, so a
    /// click into a background window still lands where it was made.
    pub fn on_cursor_moved(&mut self, pos: (f64, f64), now: Instant) {
        self.cursor = Some(pos);
        self.cursor_inside = true;
        if !self.is_enabled() || !self.focused {
            return;
        }
        let at = if self.buttons_down > 0 {
            Some(to_normalized_clamped(self.rect, pos))
        } else {
            to_normalized(self.rect, pos)
        };
        if let Some((x, y)) = at {
            self.coalescer.push(x, y, now);
            self.move_pending = true;
        }
    }

    /// A mouse button went down (`pressed`) or up. A press outside the
    /// picture stays local; a release goes to the host only when its press
    /// did.
    pub fn on_mouse_button(&mut self, button: WinitButton, pressed: bool) {
        if pressed {
            // A click into the window takes it, even before the platform
            // reports focus.
            self.focused = true;
        }
        if !self.is_enabled() {
            return;
        }
        let (Some(mapped), Some(pos)) = (map_button(button), self.cursor) else {
            return;
        };
        let code = mapped as i32;
        let (x, y) = if pressed {
            let Some(at) = to_normalized(self.rect, pos) else {
                return;
            };
            if !self.held.press_button(mapped) {
                return;
            }
            self.buttons_down += 1;
            at
        } else {
            if !self.held.release_button(mapped) {
                return;
            }
            self.buttons_down = self.buttons_down.saturating_sub(1);
            to_normalized_clamped(self.rect, pos)
        };
        self.flush_move();
        self.send(Event::PointerButton(PointerButton {
            button: code,
            pressed,
            x,
            y,
        }));
    }

    /// The wheel turned or the touchpad scrolled. Only a scroll over the
    /// picture goes to the host.
    pub fn on_scroll(&mut self, delta: MouseScrollDelta) {
        if !self.is_enabled() || !self.cursor_over_picture() {
            return;
        }
        let scroll = match delta {
            MouseScrollDelta::LineDelta(dx, dy) => Scroll {
                dx,
                dy,
                precise: false,
            },
            MouseScrollDelta::PixelDelta(delta) => {
                let (dx, dy) = self.window_to_session_pixels(delta.x, delta.y);
                Scroll {
                    dx,
                    dy,
                    precise: true,
                }
            }
        };
        if scroll.dx == 0.0 && scroll.dy == 0.0 {
            return;
        }
        self.flush_move();
        self.send(Event::Scroll(scroll));
    }

    /// A distance in window pixels as pixels of the session.
    ///
    /// Contract with the host: a precise [`Scroll`]'s `dx`/`dy` are pixels
    /// of the fixed session size from `SessionConfig` (`width` x `height`),
    /// not of the decoded frame, whose size changes with adaptive
    /// resolution. The host turns them into its own points with that same
    /// session size. The decoded picture has the session's aspect, so the
    /// on-screen rect it sets scales the same in both directions.
    #[allow(clippy::cast_possible_truncation)]
    fn window_to_session_pixels(&self, dx: f64, dy: f64) -> (f32, f32) {
        let (width, height) = self.session.unwrap_or(self.picture);
        let sx = f64::from(width.max(1)) / self.rect.w.max(1.0);
        let sy = f64::from(height.max(1)) / self.rect.h.max(1.0);
        ((dx * sx) as f32, (dy * sy) as f32)
    }

    /// Whether the last cursor position is on the picture.
    fn cursor_over_picture(&self) -> bool {
        self.cursor
            .is_some_and(|pos| to_normalized(self.rect, pos).is_some())
    }

    /// A key went down (`pressed`) or up. Keys are sent by physical
    /// position as HID usages; a key with no usage stays local.
    ///
    /// An OS auto-repeat (`repeat`) of a key the host has down is sent as
    /// one more press: macOS does not repeat keys posted with `CGEventPost`,
    /// so without these a held Backspace would delete one character. The
    /// host marks a press of a key already down as an auto-repeat. A repeat
    /// of a key the host never saw go down stays local, and the release is
    /// sent once.
    pub fn on_key(&mut self, key: PhysicalKey, pressed: bool, repeat: bool) -> bool {
        let PhysicalKey::Code(code) = key else {
            return false;
        };
        if pressed
            && !repeat
            && is_local_shortcut(
                code,
                self.shortcuts.command_down,
                self.shortcuts.macos_shortcuts,
            )
        {
            self.send_key(0xE3, false, false);
            self.send_key(0xE7, false, false);
            return true;
        }
        if !self.is_enabled() {
            return false;
        }
        let Some(usage) = keycode_to_hid(code) else {
            return false;
        };
        if code == KeyCode::CapsLock {
            // Caps Lock toggles on the press; its repeats would toggle again.
            if !repeat {
                for &state in caps_lock_states(pressed, self.shortcuts.caps_events_are_state) {
                    self.send_key(usage, state, false);
                }
            }
            return false;
        }
        self.send_key(usage, pressed, repeat);
        false
    }

    /// Sends one key event for `usage` if the host should get it.
    fn send_key(&mut self, usage: u32, pressed: bool, repeat: bool) {
        let send = if !pressed {
            // A release whose press the host never saw (the key went down
            // before input was on, or before the window had focus) stays
            // local.
            self.held.release_key(usage)
        } else if repeat {
            self.held.is_key_down(usage)
        } else {
            // A second plain press of a key already down is not a repeat
            // and is dropped.
            self.held.press_key(usage)
        };
        if send {
            self.send(Event::Key(KeyEvent { usage, pressed }));
        }
    }

    /// The cursor left the window. During a drag the last position is kept,
    /// so the release still lands at the edge where the drag left.
    pub fn on_cursor_left(&mut self) {
        self.cursor_inside = false;
        if self.buttons_down == 0 {
            self.cursor = None;
        }
    }

    /// Whether the local cursor should be hidden: input is on and the
    /// cursor is over the picture, where the host draws its own cursor into
    /// the video.
    #[must_use]
    pub fn wants_cursor_hidden(&self) -> bool {
        self.is_enabled() && self.focused && self.cursor_inside && self.cursor_over_picture()
    }

    /// The window gained or lost keyboard focus. Pointer moves go to the
    /// host only while it has focus. On a loss the host lets go of
    /// everything, since the key and button releases now go to another
    /// window.
    pub fn on_focus(&mut self, focused: bool) {
        let was_focused = self.focused;
        self.focused = focused;
        if !focused {
            self.shortcuts.command_down = false;
        }
        if focused || !was_focused || !self.is_enabled() {
            return;
        }
        self.flush_move();
        self.release_all();
        self.held.clear();
        self.buttons_down = 0;
    }

    /// Sends the coalesced move when it is due. Call it from every event
    /// loop pass.
    pub fn tick(&mut self, now: Instant) {
        // The writer task ends when Stream 0 fails, which can be before the
        // app hears the session is over. Stop then rather than queue into
        // nothing.
        if self.sink.as_ref().is_some_and(InputSink::is_closed) {
            self.attach(None);
            return;
        }
        if let Some((x, y)) = self.coalescer.take_due(now) {
            self.move_pending = false;
            self.send_move(x, y);
        }
    }

    /// Whether a move waits in the coalescer, so the event loop must wake
    /// again soon to [`tick`](Self::tick).
    #[must_use]
    pub const fn has_pending_move(&self) -> bool {
        self.move_pending
    }

    /// Sends the waiting move now, so what follows it lands in the right
    /// place.
    fn flush_move(&mut self) {
        if let Some((x, y)) = self.coalescer.flush() {
            self.send_move(x, y);
        }
        self.move_pending = false;
    }

    fn send_move(&self, x: f32, y: f32) {
        self.send(Event::PointerMove(PointerMove { x, y }));
    }

    /// The window's inner size in physical pixels.
    pub fn set_window_size(&mut self, width: u32, height: u32) {
        self.window = (width, height);
        self.rect = picture_rect(self.window, self.picture);
    }

    /// The size of the streamed picture in its own pixels.
    pub fn set_picture_size(&mut self, width: u32, height: u32) {
        if self.picture == (width, height) {
            return;
        }
        self.picture = (width, height);
        self.rect = picture_rect(self.window, self.picture);
    }

    /// The session size from `SessionConfig`, which precise scroll is
    /// measured in (see [`on_scroll`](Self::on_scroll)).
    pub fn set_session_size(&mut self, width: u32, height: u32) {
        self.session = Some((width, height));
    }

    /// Where the picture sits in the window.
    #[must_use]
    pub const fn picture_rect(&self) -> PictureRect {
        self.rect
    }

    /// Sends `ReleaseAll` when a session is attached.
    fn release_all(&self) {
        self.send(Event::ReleaseAll(ReleaseAll {}));
    }

    fn send(&self, event: Event) {
        if let Some(sink) = &self.sink {
            if !sink.send(InputEvent { event: Some(event) }) {
                tracing::trace!("input event not queued");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use renderd_proto::generated::renderd::{KeyEvent, PointerMove};

    fn pointer(x: f32) -> InputEvent {
        InputEvent {
            event: Some(Event::PointerMove(PointerMove { x, y: 0.5 })),
        }
    }

    fn key(usage: u32) -> InputEvent {
        InputEvent {
            event: Some(Event::Key(KeyEvent {
                usage,
                pressed: true,
            })),
        }
    }

    #[test]
    fn moves_are_capped_but_keys_are_not() {
        let (sink, mut source) = input_channel();
        for _ in 0..MAX_QUEUED_MOVES {
            assert!(sink.send(pointer(0.1)));
        }
        assert!(!sink.send(pointer(0.2)), "a move past the cap is dropped");
        assert!(sink.send(key(4)), "a key is never dropped");
        assert_eq!(source.try_recv(), Some(pointer(0.1)));
        assert!(sink.send(pointer(0.3)), "taking a move frees a slot");
    }

    #[test]
    fn order_is_kept_across_kinds() {
        let (sink, mut source) = input_channel();
        assert!(sink.send(pointer(0.1)));
        assert!(sink.send(key(4)));
        assert!(sink.send(pointer(0.2)));
        assert_eq!(source.try_recv(), Some(pointer(0.1)));
        assert_eq!(source.try_recv(), Some(key(4)));
        assert_eq!(source.try_recv(), Some(pointer(0.2)));
        assert_eq!(source.try_recv(), None);
    }

    #[test]
    fn send_fails_once_the_source_is_gone() {
        let (sink, source) = input_channel();
        drop(source);
        assert!(sink.is_closed());
        assert!(!sink.send(key(4)));
        assert!(!sink.send(pointer(0.1)));
    }

    fn drain(source: &mut InputSource) -> Vec<Event> {
        std::iter::from_fn(|| source.try_recv())
            .filter_map(|e| e.event)
            .collect()
    }

    /// A forwarder with a 1000x500 window showing a 2000x1000 picture, so
    /// the picture fills the window at half scale.
    fn attached() -> (InputForwarder, InputSource) {
        let (sink, mut source) = input_channel();
        let mut fwd = InputForwarder::new();
        fwd.set_window_size(1000, 500);
        fwd.set_picture_size(2000, 1000);
        fwd.on_focus(true);
        fwd.attach(Some(sink));
        drain(&mut source);
        (fwd, source)
    }

    #[test]
    fn the_link_hands_over_the_latest_state() {
        let link = SessionLink::default();
        assert!(link.get().sink.is_none());
        let (sink, _source) = input_channel();
        let writer = link.clone();
        writer.set(SessionInput {
            sink: Some(sink.clone()),
            picture: Some((1920, 1080)),
            files: None,
        });
        let got = link.get();
        assert!(got.sink.is_some_and(|s| s.same_channel(&sink)));
        assert_eq!(got.picture, Some((1920, 1080)));
    }

    #[test]
    fn starts_disabled() {
        assert!(!InputForwarder::new().is_enabled());
        let (fwd, _source) = attached();
        assert!(fwd.is_enabled());
    }

    #[test]
    fn detach_releases_everything() {
        let (mut fwd, mut source) = attached();
        fwd.attach(None);
        assert!(!fwd.is_enabled());
        // The sink is gone with the detach, so nothing can follow it.
        assert_eq!(drain(&mut source), vec![Event::ReleaseAll(ReleaseAll {})]);
    }

    #[test]
    fn attaching_the_same_sink_again_changes_nothing() {
        let (sink, mut source) = input_channel();
        let mut fwd = InputForwarder::new();
        fwd.attach(Some(sink.clone()));
        fwd.attach(Some(sink));
        assert_eq!(drain(&mut source), vec![]);
    }

    fn moved(x: f32, y: f32) -> Event {
        Event::PointerMove(PointerMove { x, y })
    }

    #[test]
    fn moves_inside_the_picture_are_normalized() {
        let (mut fwd, mut source) = attached();
        let now = Instant::now();
        fwd.on_cursor_moved((250.0, 125.0), now);
        assert!(fwd.has_pending_move());
        fwd.tick(now + std::time::Duration::from_secs(1));
        assert!(!fwd.has_pending_move());
        assert_eq!(drain(&mut source), vec![moved(0.25, 0.25)]);
    }

    #[test]
    fn a_gone_writer_turns_input_off() {
        let (mut fwd, source) = attached();
        drop(source);
        fwd.tick(Instant::now());
        assert!(!fwd.is_enabled());
    }

    #[test]
    fn moves_wait_for_focus_or_a_click() {
        let (mut fwd, mut source) = attached();
        let start = Instant::now();
        let at = |secs| start + std::time::Duration::from_secs(secs);
        fwd.on_focus(false);
        drain(&mut source);
        // Hovering over the window in the background moves nothing.
        fwd.on_cursor_moved((250.0, 125.0), at(1));
        assert!(!fwd.has_pending_move());
        fwd.tick(at(1));
        assert_eq!(drain(&mut source), vec![]);
        // A click into it goes, and moves follow it.
        fwd.on_mouse_button(WinitButton::Left, true);
        fwd.on_mouse_button(WinitButton::Left, false);
        fwd.on_cursor_moved((500.0, 250.0), at(2));
        fwd.tick(at(2));
        // Focus lost again, then given back by the platform.
        fwd.on_focus(false);
        fwd.on_cursor_moved((750.0, 375.0), at(3));
        fwd.tick(at(3));
        fwd.on_focus(true);
        fwd.on_cursor_moved((100.0, 50.0), at(4));
        fwd.tick(at(4));
        assert_eq!(
            drain(&mut source),
            vec![
                button(MouseButton::Left, true, 0.25, 0.25),
                button(MouseButton::Left, false, 0.25, 0.25),
                moved(0.5, 0.5),
                Event::ReleaseAll(ReleaseAll {}),
                moved(0.1, 0.1),
            ]
        );
    }

    #[test]
    fn moves_are_dropped_while_disabled() {
        let mut fwd = InputForwarder::new();
        fwd.on_cursor_moved((10.0, 10.0), Instant::now());
        assert!(!fwd.has_pending_move());
    }

    fn button(button: MouseButton, pressed: bool, x: f32, y: f32) -> Event {
        Event::PointerButton(PointerButton {
            button: button as i32,
            pressed,
            x,
            y,
        })
    }

    #[test]
    fn buttons_map_to_the_protocol() {
        assert_eq!(map_button(WinitButton::Left), Some(MouseButton::Left));
        assert_eq!(map_button(WinitButton::Right), Some(MouseButton::Right));
        assert_eq!(map_button(WinitButton::Middle), Some(MouseButton::Middle));
        assert_eq!(map_button(WinitButton::Back), Some(MouseButton::Back));
        assert_eq!(map_button(WinitButton::Forward), Some(MouseButton::Forward));
        assert_eq!(map_button(WinitButton::Other(7)), None);
    }

    #[test]
    fn a_click_inside_goes_to_the_host() {
        let (mut fwd, mut source) = attached();
        let now = Instant::now();
        fwd.on_cursor_moved((500.0, 250.0), now);
        fwd.tick(now + std::time::Duration::from_secs(1));
        fwd.on_mouse_button(WinitButton::Right, true);
        fwd.on_mouse_button(WinitButton::Right, false);
        assert_eq!(
            drain(&mut source),
            vec![
                moved(0.5, 0.5),
                button(MouseButton::Right, true, 0.5, 0.5),
                button(MouseButton::Right, false, 0.5, 0.5),
            ]
        );
    }

    #[test]
    fn a_click_outside_the_picture_stays_local() {
        let (sink, mut source) = input_channel();
        let mut fwd = InputForwarder::new();
        // A 2000x1000 picture in a square window: bars above and below.
        fwd.set_window_size(1000, 1000);
        fwd.set_picture_size(2000, 1000);
        fwd.attach(Some(sink));
        drain(&mut source);
        fwd.on_cursor_moved((500.0, 100.0), Instant::now());
        fwd.on_mouse_button(WinitButton::Left, true);
        fwd.on_mouse_button(WinitButton::Left, false);
        assert_eq!(drain(&mut source), vec![]);
    }

    #[test]
    fn a_pending_move_goes_before_the_button() {
        let (mut fwd, mut source) = attached();
        fwd.on_cursor_moved((100.0, 50.0), Instant::now());
        fwd.on_mouse_button(WinitButton::Left, true);
        assert!(!fwd.has_pending_move());
        assert_eq!(
            drain(&mut source),
            vec![moved(0.1, 0.1), button(MouseButton::Left, true, 0.1, 0.1)]
        );
    }

    #[test]
    fn a_drag_out_of_the_picture_is_clamped() {
        let (sink, mut source) = input_channel();
        let mut fwd = InputForwarder::new();
        fwd.set_window_size(1000, 1000);
        fwd.set_picture_size(2000, 1000);
        fwd.on_focus(true);
        fwd.attach(Some(sink));
        let later = Instant::now() + std::time::Duration::from_secs(1);
        fwd.on_cursor_moved((500.0, 500.0), later);
        fwd.on_mouse_button(WinitButton::Left, true);
        fwd.on_cursor_moved((1200.0, 100.0), later);
        fwd.tick(later);
        fwd.on_mouse_button(WinitButton::Left, false);
        // Without a button held, a move outside goes nowhere.
        fwd.on_cursor_moved((500.0, 100.0), later);
        fwd.tick(later);
        assert_eq!(
            drain(&mut source),
            vec![
                moved(0.5, 0.5),
                button(MouseButton::Left, true, 0.5, 0.5),
                moved(1.0, 0.0),
                button(MouseButton::Left, false, 1.0, 0.0),
            ]
        );
    }

    fn scrolled(dx: f32, dy: f32, precise: bool) -> Event {
        Event::Scroll(Scroll { dx, dy, precise })
    }

    #[test]
    fn wheel_lines_go_as_coarse_scroll() {
        let (mut fwd, mut source) = attached();
        fwd.on_cursor_moved((500.0, 250.0), Instant::now());
        fwd.on_scroll(MouseScrollDelta::LineDelta(0.0, -2.0));
        fwd.on_scroll(MouseScrollDelta::LineDelta(0.0, 0.0));
        assert_eq!(
            drain(&mut source),
            vec![moved(0.5, 0.5), scrolled(0.0, -2.0, false)]
        );
    }

    #[test]
    fn touchpad_pixels_scale_to_session_pixels() {
        let (mut fwd, mut source) = attached();
        fwd.on_cursor_moved((500.0, 250.0), Instant::now());
        drain(&mut source);
        // The picture is shown at half size, so one window pixel is two.
        fwd.on_scroll(MouseScrollDelta::PixelDelta(
            winit::dpi::PhysicalPosition::new(3.0, -10.0),
        ));
        assert_eq!(
            drain(&mut source),
            vec![moved(0.5, 0.5), scrolled(6.0, -20.0, true)]
        );
    }

    #[test]
    fn touchpad_pixels_use_the_session_size_not_the_decoded_size() {
        let (mut fwd, mut source) = attached();
        fwd.set_session_size(2000, 1000);
        // Adaptive resolution drops the decoded picture to half the session.
        fwd.set_picture_size(1000, 500);
        fwd.on_cursor_moved((500.0, 250.0), Instant::now());
        drain(&mut source);
        fwd.on_scroll(MouseScrollDelta::PixelDelta(
            winit::dpi::PhysicalPosition::new(3.0, -10.0),
        ));
        assert_eq!(
            drain(&mut source),
            vec![moved(0.5, 0.5), scrolled(6.0, -20.0, true)]
        );
    }

    #[test]
    fn a_scroll_off_the_picture_stays_local() {
        let (mut fwd, mut source) = attached();
        fwd.on_cursor_moved((-5.0, 250.0), Instant::now());
        fwd.on_scroll(MouseScrollDelta::LineDelta(0.0, 1.0));
        assert_eq!(drain(&mut source), vec![]);
    }

    use winit::keyboard::{KeyCode, NativeKeyCode};

    fn key_event(usage: u32, pressed: bool) -> Event {
        Event::Key(KeyEvent { usage, pressed })
    }

    #[test]
    fn keys_go_as_hid_usages() {
        let (mut fwd, mut source) = attached();
        fwd.on_key(PhysicalKey::Code(KeyCode::KeyA), true, false);
        fwd.on_key(PhysicalKey::Code(KeyCode::KeyA), false, false);
        assert_eq!(
            drain(&mut source),
            vec![key_event(0x04, true), key_event(0x04, false)]
        );
    }

    #[test]
    fn auto_repeat_of_a_held_key_is_sent_as_presses() {
        let (mut fwd, mut source) = attached();
        let backspace = PhysicalKey::Code(KeyCode::Backspace);
        fwd.on_key(backspace, true, false);
        fwd.on_key(backspace, true, true);
        fwd.on_key(backspace, true, true);
        fwd.on_key(backspace, false, false);
        fwd.on_key(backspace, false, false);
        assert_eq!(
            drain(&mut source),
            vec![
                key_event(0x2A, true),
                key_event(0x2A, true),
                key_event(0x2A, true),
                key_event(0x2A, false),
            ]
        );
    }

    #[test]
    fn auto_repeat_of_a_key_the_host_never_saw_stays_local() {
        let (mut fwd, mut source) = attached();
        let a = PhysicalKey::Code(KeyCode::KeyA);
        // A went down before input was on, so only its repeats arrive.
        fwd.on_key(a, true, true);
        fwd.on_key(a, false, false);
        assert_eq!(drain(&mut source), vec![]);
    }

    #[test]
    fn caps_lock_states_are_a_tap_per_toggle() {
        assert_eq!(caps_lock_states(true, false), &[true]);
        assert_eq!(caps_lock_states(false, false), &[false]);
        assert_eq!(caps_lock_states(true, true), &[true, false]);
        assert_eq!(caps_lock_states(false, true), &[true, false]);
    }

    #[test]
    fn caps_lock_taps_go_as_press_then_release() {
        let caps = PhysicalKey::Code(KeyCode::CapsLock);
        let tap = vec![key_event(0x39, true), key_event(0x39, false)];
        for state_events in [false, true] {
            let (mut fwd, mut source) = attached();
            fwd.shortcuts.caps_events_are_state = state_events;
            // With state events this is Caps turning on, then off; with
            // tap events it is one whole tap.
            fwd.on_key(caps, true, false);
            fwd.on_key(caps, true, true);
            fwd.on_key(caps, false, false);
            if !state_events {
                fwd.on_key(caps, true, false);
                fwd.on_key(caps, false, false);
            }
            assert_eq!(
                drain(&mut source),
                [tap.clone(), tap.clone()].concat(),
                "caps events are state: {state_events}"
            );
        }
    }

    #[test]
    fn a_release_without_a_sent_press_stays_local() {
        let (mut fwd, mut source) = attached();
        fwd.on_key(PhysicalKey::Code(KeyCode::Enter), false, false);
        assert_eq!(drain(&mut source), vec![]);
    }

    #[test]
    fn local_shortcuts_only_match_command_q_on_macos() {
        assert!(is_local_shortcut(KeyCode::KeyQ, true, true));
        assert!(!is_local_shortcut(KeyCode::KeyQ, false, true));
        assert!(!is_local_shortcut(KeyCode::KeyQ, true, false));
        assert!(!is_local_shortcut(KeyCode::KeyW, true, true));
    }

    #[test]
    fn command_q_releases_both_commands_and_stays_local() {
        let (mut fwd, mut source) = attached();
        fwd.shortcuts.macos_shortcuts = true;
        fwd.on_key(PhysicalKey::Code(KeyCode::SuperLeft), true, false);
        fwd.on_key(PhysicalKey::Code(KeyCode::SuperRight), true, false);
        fwd.shortcuts.command_down = true;
        assert!(fwd.on_key(PhysicalKey::Code(KeyCode::KeyQ), true, false));
        assert_eq!(
            drain(&mut source),
            vec![
                key_event(0xE3, true),
                key_event(0xE7, true),
                key_event(0xE3, false),
                key_event(0xE7, false)
            ]
        );
        fwd.attach(None);
        assert_eq!(drain(&mut source), vec![Event::ReleaseAll(ReleaseAll {})]);
    }

    #[test]
    fn command_w_reaches_the_host() {
        let (mut fwd, mut source) = attached();
        fwd.shortcuts.macos_shortcuts = true;
        fwd.shortcuts.command_down = true;
        fwd.on_key(PhysicalKey::Code(KeyCode::SuperLeft), true, false);
        assert!(!fwd.on_key(PhysicalKey::Code(KeyCode::KeyW), true, false));
        fwd.on_key(PhysicalKey::Code(KeyCode::KeyW), false, false);
        assert_eq!(
            drain(&mut source),
            vec![
                key_event(0xE3, true),
                key_event(0x1A, true),
                key_event(0x1A, false)
            ]
        );
    }

    #[test]
    fn command_tab_focus_loss_clears_keys_and_buttons() {
        let (mut fwd, mut source) = attached();
        fwd.on_cursor_moved((500.0, 250.0), Instant::now());
        fwd.on_key(PhysicalKey::Code(KeyCode::SuperLeft), true, false);
        fwd.on_key(PhysicalKey::Code(KeyCode::Tab), true, false);
        fwd.on_mouse_button(WinitButton::Left, true);
        fwd.on_focus(false);
        fwd.on_focus(false);
        fwd.on_key(PhysicalKey::Code(KeyCode::SuperLeft), false, false);
        fwd.on_key(PhysicalKey::Code(KeyCode::Tab), false, false);
        fwd.on_mouse_button(WinitButton::Left, false);
        let events = drain(&mut source);
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event, Event::ReleaseAll(_)))
                .count(),
            1
        );
        assert_eq!(events.len(), 5);
        assert!(fwd.held.is_empty());
    }

    #[test]
    fn losing_focus_releases_everything_once() {
        let (mut fwd, mut source) = attached();
        fwd.on_cursor_moved((500.0, 250.0), Instant::now());
        fwd.on_key(PhysicalKey::Code(KeyCode::ShiftLeft), true, false);
        fwd.on_mouse_button(WinitButton::Left, true);
        fwd.on_focus(false);
        // The releases arrive after focus moved on: the host already let go.
        fwd.on_key(PhysicalKey::Code(KeyCode::ShiftLeft), false, false);
        fwd.on_mouse_button(WinitButton::Left, false);
        fwd.on_focus(true);
        assert_eq!(
            drain(&mut source),
            vec![
                key_event(0xE1, true),
                moved(0.5, 0.5),
                button(MouseButton::Left, true, 0.5, 0.5),
                Event::ReleaseAll(ReleaseAll {}),
            ]
        );
    }

    #[test]
    fn the_cursor_hides_only_over_the_picture_with_input_on() {
        let (sink, _source) = input_channel();
        let mut fwd = InputForwarder::new();
        fwd.set_window_size(1000, 1000);
        fwd.set_picture_size(2000, 1000);
        fwd.on_focus(true);
        let now = Instant::now();
        fwd.on_cursor_moved((500.0, 500.0), now);
        assert!(!fwd.wants_cursor_hidden(), "input is off");
        fwd.attach(Some(sink));
        assert!(fwd.wants_cursor_hidden());
        fwd.on_cursor_moved((500.0, 100.0), now);
        assert!(!fwd.wants_cursor_hidden(), "over the letterbox bar");
        fwd.on_cursor_moved((500.0, 500.0), now);
        fwd.on_mouse_button(WinitButton::Left, true);
        fwd.on_cursor_left();
        assert!(
            !fwd.wants_cursor_hidden(),
            "outside the window during a drag"
        );
        fwd.on_mouse_button(WinitButton::Left, false);
        fwd.on_cursor_moved((500.0, 500.0), now);
        fwd.on_focus(false);
        assert!(!fwd.wants_cursor_hidden(), "window lost focus");
        fwd.on_focus(true);
        assert!(fwd.wants_cursor_hidden());
        fwd.attach(None);
        assert!(!fwd.wants_cursor_hidden(), "input is off again");
    }

    #[test]
    fn window_events_drive_the_forwarder() {
        use winit::dpi::PhysicalPosition;
        use winit::event::{DeviceId, TouchPhase};
        let device_id = DeviceId::dummy();
        let (mut fwd, mut source) = attached();
        let now = Instant::now();
        let events = [
            WindowEvent::CursorMoved {
                device_id,
                position: PhysicalPosition::new(500.0, 250.0),
            },
            WindowEvent::MouseInput {
                device_id,
                state: ElementState::Pressed,
                button: WinitButton::Left,
            },
            WindowEvent::MouseInput {
                device_id,
                state: ElementState::Released,
                button: WinitButton::Left,
            },
            WindowEvent::MouseWheel {
                device_id,
                delta: MouseScrollDelta::LineDelta(0.0, 1.0),
                phase: TouchPhase::Moved,
            },
            WindowEvent::CursorLeft { device_id },
            WindowEvent::Focused(false),
        ];
        for event in &events {
            fwd.handle_window_event(event, now);
        }
        assert!(!fwd.wants_cursor_hidden());
        assert_eq!(
            drain(&mut source),
            vec![
                moved(0.5, 0.5),
                button(MouseButton::Left, true, 0.5, 0.5),
                button(MouseButton::Left, false, 0.5, 0.5),
                scrolled(0.0, 1.0, false),
                Event::ReleaseAll(ReleaseAll {}),
            ]
        );
    }

    #[test]
    fn unmapped_keys_stay_local() {
        let (mut fwd, mut source) = attached();
        fwd.on_key(
            PhysicalKey::Unidentified(NativeKeyCode::Windows(0x1234)),
            true,
            false,
        );
        assert_eq!(drain(&mut source), vec![]);
    }

    #[test]
    fn keys_are_dropped_while_disabled() {
        let (mut fwd, mut source) = attached();
        fwd.attach(None);
        drain(&mut source);
        fwd.on_key(PhysicalKey::Code(KeyCode::KeyA), true, false);
        assert_eq!(drain(&mut source), vec![]);
    }

    #[test]
    fn a_new_session_forgets_what_the_old_one_held() {
        let (mut fwd, mut first) = attached();
        fwd.on_key(PhysicalKey::Code(KeyCode::KeyB), true, false);
        let (sink, mut second) = input_channel();
        fwd.attach(Some(sink));
        fwd.on_key(PhysicalKey::Code(KeyCode::KeyB), false, false);
        assert_eq!(
            drain(&mut first),
            vec![key_event(0x05, true), Event::ReleaseAll(ReleaseAll {})]
        );
        assert_eq!(
            drain(&mut second),
            vec![],
            "the new host never saw B go down"
        );
    }

    #[test]
    fn a_second_press_of_a_held_button_is_not_sent() {
        let (mut fwd, mut source) = attached();
        fwd.on_cursor_moved((500.0, 250.0), Instant::now());
        fwd.on_mouse_button(WinitButton::Left, true);
        fwd.on_mouse_button(WinitButton::Left, true);
        fwd.on_key(PhysicalKey::Code(KeyCode::KeyA), true, false);
        fwd.on_key(PhysicalKey::Code(KeyCode::KeyA), true, false);
        assert_eq!(
            drain(&mut source),
            vec![
                moved(0.5, 0.5),
                button(MouseButton::Left, true, 0.5, 0.5),
                key_event(0x04, true),
            ]
        );
    }

    #[test]
    fn a_click_before_any_move_is_ignored() {
        let (mut fwd, mut source) = attached();
        fwd.on_mouse_button(WinitButton::Left, true);
        assert_eq!(drain(&mut source), vec![]);
    }

    #[test]
    fn picture_rect_follows_window_and_picture() {
        let mut fwd = InputForwarder::new();
        fwd.set_window_size(1000, 1000);
        fwd.set_picture_size(2000, 1000);
        let rect = fwd.picture_rect();
        assert!((rect.y - 250.0).abs() < 1e-9 && (rect.h - 500.0).abs() < 1e-9);
    }
}
