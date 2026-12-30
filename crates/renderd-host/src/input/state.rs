//! Input state the host keeps per session: held keys and buttons, click
//! counting, scroll limits, and the controller that turns the viewer's
//! `InputEvent`s into injector calls.

use std::time::{Duration, Instant};

use renderd_proto::generated::renderd::{input_event::Event, InputEvent, MouseButton};

use super::geometry::Point;
use super::keymap::{self, ModifierState};
use super::InputInjector;

/// Longest gap between two presses of one button that still counts them as
/// one double or triple click.
pub const MULTI_CLICK_INTERVAL: Duration = Duration::from_millis(500);

/// Farthest the pointer may move, in points, between the presses of a double
/// or triple click.
pub const MULTI_CLICK_DISTANCE: f64 = 4.0;

/// Highest click count sent: a triple click selects a paragraph, and no
/// macOS app does more with a fourth.
pub const MAX_CLICK_COUNT: i64 = 3;

/// A mouse button the host can press.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Button {
    /// Primary button.
    Left,
    /// Secondary button.
    Right,
    /// Wheel button.
    Middle,
    /// Side button that goes back.
    Back,
    /// Side button that goes forward.
    Forward,
}

impl Button {
    /// The button the wire value `raw` names, or `None` for an unknown value.
    #[must_use]
    pub fn from_proto(raw: i32) -> Option<Self> {
        Some(match MouseButton::try_from(raw).ok()? {
            MouseButton::Left => Self::Left,
            MouseButton::Right => Self::Right,
            MouseButton::Middle => Self::Middle,
            MouseButton::Back => Self::Back,
            MouseButton::Forward => Self::Forward,
        })
    }
}

/// The keys and buttons the viewer holds down on the host, in press order.
///
/// The host must release all of them when the viewer lets go of its window
/// or goes away; otherwise a key stays down on the Mac with nobody there to
/// lift it.
#[derive(Debug, Default)]
pub struct HeldInputs {
    /// HID usage and the host key code it was pressed as.
    keys: Vec<(u32, u16)>,
    buttons: Vec<Button>,
}

impl HeldInputs {
    /// Records that `usage` went down as `keycode`. Returns `false` when it
    /// was already down (a key repeat).
    pub fn press_key(&mut self, usage: u32, keycode: u16) -> bool {
        if self.keys.iter().any(|&(held, _)| held == usage) {
            return false;
        }
        self.keys.push((usage, keycode));
        true
    }

    /// Records that `usage` went up and returns the key code it was pressed
    /// as, or `None` when it was not down.
    pub fn release_key(&mut self, usage: u32) -> Option<u16> {
        let index = self.keys.iter().position(|&(held, _)| held == usage)?;
        Some(self.keys.remove(index).1)
    }

    /// Records that `button` went down. Returns `false` when it was already
    /// down.
    pub fn press_button(&mut self, button: Button) -> bool {
        if self.buttons.contains(&button) {
            return false;
        }
        self.buttons.push(button);
        true
    }

    /// Records that `button` went up. Returns `false` when it was not down.
    pub fn release_button(&mut self, button: Button) -> bool {
        let Some(index) = self.buttons.iter().position(|&held| held == button) else {
            return false;
        };
        self.buttons.remove(index);
        true
    }

    /// The button a pointer move drags with: the first one still held.
    #[must_use]
    pub fn dragging(&self) -> Option<Button> {
        self.buttons.first().copied()
    }

    /// Whether nothing is held.
    #[cfg(test)]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty() && self.buttons.is_empty()
    }

    /// Forgets everything held and returns the key codes and buttons to
    /// release, each latest press first.
    pub fn take_all(&mut self) -> (Vec<u16>, Vec<Button>) {
        let keys = self.keys.drain(..).rev().map(|(_, code)| code).collect();
        let buttons = self.buttons.drain(..).rev().collect();
        (keys, buttons)
    }
}

/// Largest scroll, in wheel lines, one event may ask for.
pub const MAX_SCROLL_LINES: f32 = 50.0;

/// Largest scroll, in pixels, one precise event may ask for.
pub const MAX_SCROLL_PIXELS: f32 = 5000.0;

/// Limits one scroll event to a sane size.
///
/// A NaN or infinite delta becomes 0. Each axis is clamped to
/// [`MAX_SCROLL_LINES`], or [`MAX_SCROLL_PIXELS`] when `precise`, so a
/// broken or hostile viewer cannot fling a document a million lines.
#[must_use]
pub fn clamp_scroll(dx: f32, dy: f32, precise: bool) -> (f32, f32) {
    let limit = if precise {
        MAX_SCROLL_PIXELS
    } else {
        MAX_SCROLL_LINES
    };
    let clamp = |d: f32| {
        if d.is_finite() {
            d.clamp(-limit, limit)
        } else {
            0.0
        }
    };
    (clamp(dx), clamp(dy))
}

/// Turns fractional scroll deltas into whole steps without losing the
/// fractions.
///
/// The macOS scroll event takes whole lines or pixels, while a high
/// resolution wheel or a touchpad sends a fraction of a line at a time.
/// Rounding each event alone would drop those, so the remainder carries to
/// the next event on the same axis. Changing between lines and pixels
/// starts over.
#[cfg_attr(not(any(target_os = "macos", target_os = "linux")), allow(dead_code))]
#[derive(Debug, Default)]
pub struct ScrollAccumulator {
    precise: bool,
    x: f32,
    y: f32,
}

#[cfg_attr(not(any(target_os = "macos", target_os = "linux")), allow(dead_code))]
impl ScrollAccumulator {
    /// Adds (`dx`, `dy`) and returns the whole steps to send now.
    #[allow(clippy::cast_possible_truncation)]
    pub fn add(&mut self, dx: f32, dy: f32, precise: bool) -> (i32, i32) {
        if precise != self.precise {
            *self = Self {
                precise,
                ..Self::default()
            };
        }
        self.x += dx;
        self.y += dy;
        // Truncation toward zero keeps the sign of the carried remainder; a
        // value a rounding error short of a whole step still counts as one.
        // The values are bounded by clamp_scroll, far inside i32.
        let whole = |v: f32| {
            if (v - v.round()).abs() < 1e-4 {
                v.round()
            } else {
                v.trunc()
            }
        };
        let (whole_x, whole_y) = (whole(self.x), whole(self.y));
        self.x -= whole_x;
        self.y -= whole_y;
        (whole_x as i32, whole_y as i32)
    }
}

/// Counts presses into single, double and triple clicks.
///
/// The viewer sends plain presses; macOS needs each press to say which click
/// of a series it is, or a double click selects nothing.
#[derive(Debug, Default)]
pub struct ClickTracker {
    last: Option<LastPress>,
}

#[derive(Debug, Clone, Copy)]
struct LastPress {
    button: Button,
    at: Instant,
    point: Point,
    count: i64,
}

impl ClickTracker {
    /// Records a press of `button` at `point` at time `now` and returns its
    /// click count.
    ///
    /// A press continues the series when it is the same button, within
    /// [`MULTI_CLICK_INTERVAL`] of the last press and within
    /// [`MULTI_CLICK_DISTANCE`] of it; the count stops at
    /// [`MAX_CLICK_COUNT`].
    pub fn press(&mut self, button: Button, point: Point, now: Instant) -> i64 {
        let count = match self.last {
            Some(last)
                if last.button == button
                    && now.saturating_duration_since(last.at) <= MULTI_CLICK_INTERVAL
                    && (point.x - last.point.x).hypot(point.y - last.point.y)
                        <= MULTI_CLICK_DISTANCE =>
            {
                (last.count + 1).min(MAX_CLICK_COUNT)
            }
            _ => 1,
        };
        self.last = Some(LastPress {
            button,
            at: now,
            point,
            count,
        });
        count
    }

    /// The count of the latest press of `button`, which its release repeats.
    #[must_use]
    pub fn count_for(&self, button: Button) -> i64 {
        self.last
            .filter(|last| last.button == button)
            .map_or(1, |last| last.count)
    }

    /// Ends any series, so the next press is a single click.
    pub const fn reset(&mut self) {
        self.last = None;
    }
}

/// Replays one viewer's input through an [`InputInjector`].
///
/// Owns the session's input state: held keys and buttons, the click series
/// and the modifiers, whose flags go with every event.
#[derive(Debug)]
pub struct InputController<I: InputInjector> {
    injector: I,
    held: HeldInputs,
    clicks: ClickTracker,
    modifiers: ModifierState,
    /// Where the pointer was last put, for releases that carry no position.
    last_point: Option<Point>,
    /// The session's size in pixels (`SessionConfig` width and height), to
    /// turn precise scroll pixels into display points.
    session_size: Option<(u32, u32)>,
    /// HID usage to the host's key code.
    keycode_for: fn(u32) -> Option<u16>,
}

impl<I: InputInjector> InputController<I> {
    /// A controller with nothing held that injects through `injector`.
    pub fn new(injector: I) -> Self {
        Self {
            injector,
            held: HeldInputs::default(),
            clicks: ClickTracker::default(),
            modifiers: ModifierState::default(),
            last_point: None,
            session_size: None,
            keycode_for: keymap::hid_to_mac_keycode,
        }
    }

    /// Uses `keycode_for` instead of the built-in macOS key table: the
    /// evdev table on a Linux host (see [`super::platform_keymap`]).
    #[must_use]
    pub fn with_keymap(mut self, keycode_for: fn(u32) -> Option<u16>) -> Self {
        self.keycode_for = keycode_for;
        self
    }

    /// Sets the session's size, `width` x `height` pixels: the
    /// `SessionConfig` width and height agreed with the viewer.
    ///
    /// The viewer sends precise scroll deltas in pixels of that size, not of
    /// the frames it decodes, which the resolution governor makes smaller or
    /// larger with the link. So this must be the fixed session size and never
    /// the current encode size. Without a size the deltas are taken as
    /// display points.
    #[must_use]
    pub const fn with_session_size(mut self, width: u32, height: u32) -> Self {
        if width > 0 && height > 0 {
            self.session_size = Some((width, height));
        }
        self
    }

    /// The injector, for inspection.
    #[cfg(test)]
    pub const fn injector(&self) -> &I {
        &self.injector
    }

    /// Replays `event`.
    pub fn handle(&mut self, event: &InputEvent) {
        self.handle_at(event, Instant::now());
    }

    /// Replays `event` as if it arrived at `now`.
    pub fn handle_at(&mut self, event: &InputEvent, now: Instant) {
        match event.event {
            Some(Event::PointerMove(m)) => self.pointer_move(m.x, m.y),
            Some(Event::PointerButton(b)) => {
                if let Some(button) = Button::from_proto(b.button) {
                    self.pointer_button(button, b.pressed, b.x, b.y, now);
                }
            }
            Some(Event::Scroll(s)) => self.scroll(s.dx, s.dy, s.precise),
            Some(Event::Key(k)) => self.key(k.usage, k.pressed),
            Some(Event::ReleaseAll(_)) => self.release_all(),
            None => {}
        }
    }

    /// Releases every button and key the viewer holds, latest press first,
    /// and clears the modifiers and the click series.
    ///
    /// Runs on `ReleaseAll`, when the session ends, and on drop, so nothing
    /// stays pressed on the host after the viewer is gone.
    pub fn release_all(&mut self) {
        let (keys, buttons) = self.held.take_all();
        self.modifiers.reset();
        if let Some(p) = self.last_point {
            for button in buttons {
                let count = self.clicks.count_for(button);
                self.injector.button(button, false, p, count, 0);
            }
        }
        self.clicks.reset();
        for keycode in keys {
            self.injector.key(keycode, false, false, 0);
        }
    }

    /// The global point for the normalized (`x`, `y`), or `None` if the
    /// position or the display is unusable.
    fn point(&self, x: f32, y: f32) -> Option<Point> {
        let bounds = self.injector.bounds()?;
        let (x, y) = self
            .session_size
            .map_or((x, y), |stream| bounds.on_screen(x, y, stream));
        bounds.to_global(x, y)
    }

    fn pointer_move(&mut self, x: f32, y: f32) {
        let Some(p) = self.point(x, y) else {
            return;
        };
        self.last_point = Some(p);
        let flags = self.modifiers.flags();
        self.injector.move_to(p, self.held.dragging(), flags);
    }

    /// Presses or releases `button` at (`x`, `y`). A press of a button
    /// already down, or a release of one that is not, is dropped so the
    /// host never sees an unbalanced pair.
    ///
    /// A press at an unusable position is dropped. A release never is: the
    /// button is forgotten as held either way, and the up goes to the last
    /// known point, so a bad position or a vanished display cannot leave a
    /// button stuck down on the host.
    fn pointer_button(&mut self, button: Button, pressed: bool, x: f32, y: f32, now: Instant) {
        if !pressed {
            self.pointer_release(button, x, y);
            return;
        }
        let Some(p) = self.point(x, y) else {
            return;
        };
        if !self.held.press_button(button) {
            return;
        }
        let count = self.clicks.press(button, p, now);
        self.last_point = Some(p);
        let flags = self.modifiers.flags();
        self.injector.button(button, true, p, count, flags);
    }

    /// Releases `button` at (`x`, `y`), or at the last known point when that
    /// position is unusable. With no point known at all the up cannot be
    /// placed and is not sent, but the button is still forgotten.
    fn pointer_release(&mut self, button: Button, x: f32, y: f32) {
        if !self.held.release_button(button) {
            return;
        }
        let Some(p) = self.point(x, y).or(self.last_point) else {
            return;
        };
        self.last_point = Some(p);
        let count = self.clicks.count_for(button);
        let flags = self.modifiers.flags();
        self.injector.button(button, false, p, count, flags);
    }

    /// Presses or releases the key with HID usage `usage`.
    ///
    /// The modifier state changes first, so a Shift press carries the Shift
    /// flag and its release does not. A press of a held key is the viewer's
    /// key repeat: it is sent again as a key down marked as a repeat, and
    /// leaves the modifiers alone, so a repeat of Caps Lock does not toggle
    /// it. One release lifts the key however often it repeated. A release
    /// of a key that is not held, or any key with no host key code, is
    /// dropped.
    fn key(&mut self, usage: u32, pressed: bool) {
        let (keycode, repeat) = if pressed {
            let Some(keycode) = (self.keycode_for)(usage) else {
                tracing::debug!(usage, "no host key for HID usage; dropped");
                return;
            };
            let repeat = !self.held.press_key(usage, keycode);
            (keycode, repeat)
        } else {
            let Some(keycode) = self.held.release_key(usage) else {
                return;
            };
            (keycode, false)
        };
        if !repeat {
            self.modifiers.update(usage, pressed);
        }
        let flags = self.modifiers.flags();
        self.injector.key(keycode, pressed, repeat, flags);
    }

    /// Scrolls by (`dx`, `dy`) lines, or session pixels when `precise`.
    ///
    /// Contract with the viewer: precise deltas are in pixels of the session
    /// size (`SessionConfig` width and height), whatever size the frames it
    /// decodes have at the moment, so the scale below uses that size only.
    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    fn scroll(&mut self, dx: f32, dy: f32, precise: bool) {
        let (mut dx, mut dy) = clamp_scroll(dx, dy, precise);
        if precise {
            if let (Some((width, height)), Some(bounds)) =
                (self.session_size, self.injector.bounds())
            {
                // Session pixels to display points: the scale is the
                // display's size over the part of the session it fills, on
                // each axis.
                let (across, down) = bounds.share_of((width, height));
                dx = (f64::from(dx) * bounds.width / (f64::from(width) * across)) as f32;
                dy = (f64::from(dy) * bounds.height / (f64::from(height) * down)) as f32;
            }
        }
        if dx == 0.0 && dy == 0.0 {
            return;
        }
        let flags = self.modifiers.flags();
        self.injector.scroll(dx, dy, precise, flags);
    }
}

impl<I: InputInjector> Drop for InputController<I> {
    fn drop(&mut self) {
        self.release_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::geometry::DisplayBounds;
    use renderd_proto::generated::renderd::{
        KeyEvent, PointerButton, PointerMove, ReleaseAll, Scroll,
    };
    use std::cell::RefCell;
    use std::rc::Rc;

    /// One call the controller made on the injector.
    #[derive(Debug, Clone, PartialEq)]
    enum Call {
        Move(Point, Option<Button>, u64),
        Button(Button, bool, Point, i64, u64),
        Scroll(f32, f32, bool, u64),
        /// Key code, down, repeat, flags.
        Key(u16, bool, bool, u64),
    }

    /// Records every call, on a 1000 x 500 point display at (100, 50). The
    /// log is shared so it can be read after the controller is dropped.
    #[derive(Debug, Default)]
    struct Recorder {
        calls: Rc<RefCell<Vec<Call>>>,
        gone: bool,
    }

    impl InputInjector for Recorder {
        fn bounds(&self) -> Option<DisplayBounds> {
            (!self.gone).then_some(DisplayBounds::new(100.0, 50.0, 1001.0, 501.0))
        }
        fn move_to(&mut self, p: Point, dragging: Option<Button>, flags: u64) {
            self.calls.borrow_mut().push(Call::Move(p, dragging, flags));
        }
        fn button(&mut self, b: Button, down: bool, p: Point, click_count: i64, flags: u64) {
            self.calls
                .borrow_mut()
                .push(Call::Button(b, down, p, click_count, flags));
        }
        fn scroll(&mut self, dx: f32, dy: f32, precise: bool, flags: u64) {
            self.calls
                .borrow_mut()
                .push(Call::Scroll(dx, dy, precise, flags));
        }
        fn key(&mut self, keycode: u16, down: bool, repeat: bool, flags: u64) {
            self.calls
                .borrow_mut()
                .push(Call::Key(keycode, down, repeat, flags));
        }
    }

    const USAGE_A: u32 = 0x04;
    const USAGE_LEFT_SHIFT: u32 = 0xE1;
    const USAGE_LEFT_GUI: u32 = 0xE3;
    const USAGE_CAPS_LOCK: u32 = 0x39;
    const KEY_A: u16 = 0;
    const KEY_CAPS_LOCK: u16 = 57;
    const KEY_SHIFT: u16 = 56;
    const KEY_COMMAND: u16 = 55;

    /// A key table with just the keys these tests press, so they do not
    /// depend on the full table.
    const fn test_keymap(usage: u32) -> Option<u16> {
        match usage {
            USAGE_A => Some(KEY_A),
            USAGE_LEFT_SHIFT => Some(KEY_SHIFT),
            USAGE_LEFT_GUI => Some(KEY_COMMAND),
            USAGE_CAPS_LOCK => Some(KEY_CAPS_LOCK),
            _ => None,
        }
    }

    /// The flags the real modifier state reports with `usages` held.
    fn flags_with(usages: &[u32]) -> u64 {
        let mut state = ModifierState::default();
        for &usage in usages {
            state.update(usage, true);
        }
        state.flags()
    }

    fn controller() -> InputController<Recorder> {
        InputController::new(Recorder::default()).with_keymap(test_keymap)
    }

    fn key(usage: u32, pressed: bool) -> InputEvent {
        ev(Event::Key(KeyEvent { usage, pressed }))
    }

    fn calls(c: &InputController<Recorder>) -> Vec<Call> {
        c.injector().calls.borrow().clone()
    }

    fn ev(event: Event) -> InputEvent {
        InputEvent { event: Some(event) }
    }

    fn mv(x: f32, y: f32) -> InputEvent {
        ev(Event::PointerMove(PointerMove { x, y }))
    }

    fn btn(button: MouseButton, pressed: bool, x: f32, y: f32) -> InputEvent {
        ev(Event::PointerButton(PointerButton {
            button: button as i32,
            pressed,
            x,
            y,
        }))
    }

    #[test]
    fn test_moves_land_on_the_captured_display() {
        let mut c = controller();
        c.handle(&mv(0.0, 0.0));
        c.handle(&mv(0.5, 1.0));
        assert_eq!(
            calls(&c),
            [
                Call::Move(Point::new(100.0, 50.0), None, 0),
                Call::Move(Point::new(600.0, 550.0), None, 0),
            ]
        );
    }

    #[test]
    fn test_bad_moves_are_dropped() {
        let mut c = controller();
        c.handle(&mv(f32::NAN, 0.5));
        c.handle(&InputEvent { event: None });
        c.injector.gone = true;
        c.handle(&mv(0.5, 0.5));
        assert_eq!(calls(&c), []);
    }

    #[test]
    fn test_buttons_follow_the_wire_values() {
        assert_eq!(Button::from_proto(0), Some(Button::Left));
        assert_eq!(Button::from_proto(1), Some(Button::Right));
        assert_eq!(Button::from_proto(2), Some(Button::Middle));
        assert_eq!(Button::from_proto(3), Some(Button::Back));
        assert_eq!(Button::from_proto(4), Some(Button::Forward));
        assert_eq!(Button::from_proto(5), None);
        assert_eq!(Button::from_proto(-1), None);
    }

    fn at(ms: u64) -> Instant {
        // A fixed base keeps the tests independent of the clock.
        static BASE: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        *BASE.get_or_init(Instant::now) + Duration::from_millis(ms)
    }

    const P: Point = Point::new(100.0, 100.0);

    #[test]
    fn test_quick_presses_count_up_to_a_triple_click() {
        let mut clicks = ClickTracker::default();
        assert_eq!(clicks.press(Button::Left, P, at(0)), 1);
        assert_eq!(clicks.press(Button::Left, P, at(200)), 2);
        assert_eq!(clicks.press(Button::Left, P, at(400)), 3);
        assert_eq!(clicks.press(Button::Left, P, at(600)), 3);
        assert_eq!(clicks.count_for(Button::Left), 3);
    }

    #[test]
    fn test_slow_presses_start_a_new_series() {
        let mut clicks = ClickTracker::default();
        assert_eq!(clicks.press(Button::Left, P, at(0)), 1);
        assert_eq!(clicks.press(Button::Left, P, at(500)), 2);
        assert_eq!(clicks.press(Button::Left, P, at(1001)), 1);
    }

    #[test]
    fn test_moving_away_or_another_button_starts_a_new_series() {
        let mut clicks = ClickTracker::default();
        assert_eq!(clicks.press(Button::Left, P, at(0)), 1);
        assert_eq!(
            clicks.press(Button::Left, Point::new(103.0, 102.0), at(100)),
            2
        );
        assert_eq!(
            clicks.press(Button::Left, Point::new(110.0, 102.0), at(200)),
            1
        );
        assert_eq!(
            clicks.press(Button::Right, Point::new(110.0, 102.0), at(300)),
            1
        );
        assert_eq!(clicks.count_for(Button::Left), 1);
        clicks.reset();
        assert_eq!(
            clicks.press(Button::Right, Point::new(110.0, 102.0), at(350)),
            1
        );
    }

    #[test]
    fn test_scroll_is_clamped_per_unit() {
        assert_eq!(clamp_scroll(1.5, -3.0, false), (1.5, -3.0));
        assert_eq!(clamp_scroll(80.0, -1e9, false), (50.0, -50.0));
        assert_eq!(clamp_scroll(80.0, -1e9, true), (80.0, -5000.0));
        assert_eq!(clamp_scroll(9000.0, 4999.0, true), (5000.0, 4999.0));
    }

    #[test]
    fn test_non_finite_scroll_is_dropped() {
        assert_eq!(clamp_scroll(f32::NAN, 2.0, false), (0.0, 2.0));
        assert_eq!(clamp_scroll(1.0, f32::INFINITY, true), (1.0, 0.0));
    }

    #[test]
    fn test_scroll_fractions_carry_to_the_next_event() {
        let mut acc = ScrollAccumulator::default();
        assert_eq!(acc.add(0.0, 0.4, false), (0, 0));
        assert_eq!(acc.add(0.0, 0.4, false), (0, 0));
        assert_eq!(acc.add(0.0, 0.4, false), (0, 1));
        assert_eq!(acc.add(-0.75, -0.2, false), (0, 0));
        assert_eq!(acc.add(-0.75, -1.0, false), (-1, -1));
        // x carries -0.5 from the last event.
        assert_eq!(acc.add(3.5, 0.0, false), (3, 0));
    }

    #[test]
    fn test_switching_scroll_units_drops_the_remainder() {
        let mut acc = ScrollAccumulator::default();
        assert_eq!(acc.add(0.0, 0.9, false), (0, 0));
        assert_eq!(acc.add(0.0, 0.5, true), (0, 0));
        assert_eq!(acc.add(0.0, 0.5, true), (0, 1));
    }

    #[test]
    fn test_held_keys_ignore_repeats_and_unknown_releases() {
        let mut held = HeldInputs::default();
        assert!(held.press_key(0x04, 0));
        assert!(!held.press_key(0x04, 0));
        assert_eq!(held.release_key(0x05), None);
        assert_eq!(held.release_key(0x04), Some(0));
        assert_eq!(held.release_key(0x04), None);
        assert!(held.is_empty());
    }

    #[test]
    fn test_first_held_button_drags_and_everything_releases_latest_first() {
        let mut held = HeldInputs::default();
        assert_eq!(held.dragging(), None);
        assert!(held.press_button(Button::Right));
        assert!(held.press_button(Button::Left));
        assert!(!held.press_button(Button::Left));
        assert_eq!(held.dragging(), Some(Button::Right));
        assert!(held.release_button(Button::Right));
        assert!(!held.release_button(Button::Right));
        assert_eq!(held.dragging(), Some(Button::Left));
        assert!(held.press_key(0xE1, 56));
        assert!(held.press_key(0x04, 0));
        assert_eq!(held.take_all(), (vec![0, 56], vec![Button::Left]));
        assert!(held.is_empty());
        assert_eq!(held.take_all(), (vec![], vec![]));
    }

    #[test]
    fn test_double_click_reaches_the_injector_with_counts() {
        let mut c = controller();
        let p = Point::new(600.0, 300.0);
        c.handle_at(&btn(MouseButton::Left, true, 0.5, 0.5), at(0));
        c.handle_at(&btn(MouseButton::Left, false, 0.5, 0.5), at(50));
        c.handle_at(&btn(MouseButton::Left, true, 0.5, 0.5), at(150));
        c.handle_at(&btn(MouseButton::Left, false, 0.5, 0.5), at(200));
        assert_eq!(
            calls(&c),
            [
                Call::Button(Button::Left, true, p, 1, 0),
                Call::Button(Button::Left, false, p, 1, 0),
                Call::Button(Button::Left, true, p, 2, 0),
                Call::Button(Button::Left, false, p, 2, 0),
            ]
        );
    }

    #[test]
    fn test_unbalanced_and_unknown_buttons_are_dropped() {
        let mut c = controller();
        c.handle(&btn(MouseButton::Right, false, 0.5, 0.5));
        c.handle(&ev(Event::PointerButton(PointerButton {
            button: 9,
            pressed: true,
            x: 0.5,
            y: 0.5,
        })));
        c.handle(&btn(MouseButton::Back, true, 0.0, 0.0));
        c.handle(&btn(MouseButton::Back, true, 0.0, 0.0));
        assert_eq!(
            calls(&c),
            [Call::Button(
                Button::Back,
                true,
                Point::new(100.0, 50.0),
                1,
                0
            )]
        );
    }

    #[test]
    fn test_moves_drag_while_a_button_is_held() {
        let mut c = controller();
        c.handle(&btn(MouseButton::Left, true, 0.0, 0.0));
        c.handle(&mv(0.25, 0.0));
        c.handle(&btn(MouseButton::Left, false, 0.25, 0.0));
        c.handle(&mv(0.5, 0.0));
        assert_eq!(
            calls(&c),
            [
                Call::Button(Button::Left, true, Point::new(100.0, 50.0), 1, 0),
                Call::Move(Point::new(350.0, 50.0), Some(Button::Left), 0),
                Call::Button(Button::Left, false, Point::new(350.0, 50.0), 1, 0),
                Call::Move(Point::new(600.0, 50.0), None, 0),
            ]
        );
    }

    #[test]
    fn test_release_at_a_bad_position_still_lifts_the_button() {
        let mut c = controller();
        c.handle_at(&btn(MouseButton::Left, true, 0.25, 0.0), at(0));
        c.handle_at(&btn(MouseButton::Left, false, f32::NAN, 0.0), at(10));
        // Not stuck: the next press goes through and a move is not a drag.
        c.handle_at(&btn(MouseButton::Left, true, 0.0, 0.0), at(2000));
        c.handle_at(&btn(MouseButton::Left, false, 0.0, 0.0), at(2010));
        c.handle(&mv(0.5, 0.0));
        let p = Point::new(350.0, 50.0);
        let origin = Point::new(100.0, 50.0);
        assert_eq!(
            calls(&c),
            [
                Call::Button(Button::Left, true, p, 1, 0),
                Call::Button(Button::Left, false, p, 1, 0),
                Call::Button(Button::Left, true, origin, 1, 0),
                Call::Button(Button::Left, false, origin, 1, 0),
                Call::Move(Point::new(600.0, 50.0), None, 0),
            ]
        );
    }

    #[test]
    fn test_release_after_the_display_goes_away_still_lifts_the_button() {
        let mut c = controller();
        c.handle(&btn(MouseButton::Right, true, 0.25, 0.0));
        c.injector.gone = true;
        c.handle(&btn(MouseButton::Right, false, 0.5, 0.5));
        let p = Point::new(350.0, 50.0);
        assert_eq!(
            calls(&c),
            [
                Call::Button(Button::Right, true, p, 1, 0),
                Call::Button(Button::Right, false, p, 1, 0),
            ]
        );
        // Released once: nothing is left for release_all.
        c.release_all();
        assert_eq!(calls(&c).len(), 2);
    }

    #[test]
    fn test_release_with_no_known_point_forgets_the_button() {
        let mut c = controller();
        c.held.press_button(Button::Left);
        c.handle(&btn(MouseButton::Left, false, f32::NAN, 0.0));
        assert!(c.held.is_empty());
        assert_eq!(calls(&c), []);
    }

    fn scroll(dx: f32, dy: f32, precise: bool) -> InputEvent {
        ev(Event::Scroll(Scroll { dx, dy, precise }))
    }

    #[test]
    fn test_line_scrolls_are_clamped_and_empty_ones_dropped() {
        let mut c = controller();
        c.handle(&scroll(0.0, -3.0, false));
        c.handle(&scroll(0.0, 0.0, false));
        c.handle(&scroll(f32::NAN, 0.0, false));
        c.handle(&scroll(400.0, 1.5, false));
        assert_eq!(
            calls(&c),
            [
                Call::Scroll(0.0, -3.0, false, 0),
                Call::Scroll(50.0, 1.5, false, 0),
            ]
        );
    }

    #[test]
    fn test_precise_scrolls_scale_session_pixels_to_points() {
        // The session has twice the display's resolution on each axis.
        let mut c = controller().with_session_size(2002, 1002);
        c.handle(&scroll(100.0, -40.0, true));
        c.handle(&scroll(0.0, 1e6, true));
        assert_eq!(
            calls(&c),
            [
                Call::Scroll(50.0, -20.0, true, 0),
                Call::Scroll(0.0, 2500.0, true, 0),
            ]
        );
    }

    #[test]
    fn test_a_session_of_another_shape_has_bars_beside_the_display() {
        // The 1001 x 501 display fills the middle half of the height.
        let mut c = controller().with_session_size(2002, 2004);
        c.handle(&mv(0.5, 0.25));
        c.handle(&mv(1.0, 0.75));
        // On the bar above the display, so at its upper edge.
        c.handle(&mv(0.0, 0.1));
        c.handle(&scroll(100.0, -40.0, true));
        assert_eq!(
            calls(&c),
            [
                Call::Move(Point::new(600.0, 50.0), None, 0),
                Call::Move(Point::new(1100.0, 550.0), None, 0),
                Call::Move(Point::new(100.0, 50.0), None, 0),
                Call::Scroll(50.0, -20.0, true, 0),
            ]
        );
    }

    #[test]
    fn test_shift_a_carries_the_shift_flag_until_shift_goes_up() {
        let mut c = controller();
        c.handle(&key(USAGE_LEFT_SHIFT, true));
        c.handle(&key(USAGE_A, true));
        c.handle(&key(USAGE_A, false));
        c.handle(&key(USAGE_LEFT_SHIFT, false));
        let shift = flags_with(&[USAGE_LEFT_SHIFT]);
        assert_eq!(
            calls(&c),
            [
                Call::Key(KEY_SHIFT, true, false, shift),
                Call::Key(KEY_A, true, false, shift),
                Call::Key(KEY_A, false, false, shift),
                Call::Key(KEY_SHIFT, false, false, 0),
            ]
        );
    }

    #[test]
    fn test_command_click_carries_the_command_flag() {
        let mut c = controller();
        c.handle(&key(USAGE_LEFT_GUI, true));
        c.handle_at(&btn(MouseButton::Left, true, 0.0, 0.0), at(0));
        let command = flags_with(&[USAGE_LEFT_GUI]);
        assert_eq!(
            calls(&c)[1],
            Call::Button(Button::Left, true, Point::new(100.0, 50.0), 1, command)
        );
    }

    #[test]
    fn test_key_repeats_resend_and_stray_keys_are_dropped() {
        let mut c = controller();
        c.handle(&key(USAGE_A, true));
        c.handle(&key(USAGE_A, true));
        c.handle(&key(0x3A, true));
        c.handle(&key(USAGE_LEFT_SHIFT, false));
        c.handle(&key(USAGE_A, false));
        c.handle(&key(USAGE_A, false));
        assert_eq!(
            calls(&c),
            [
                Call::Key(KEY_A, true, false, 0),
                Call::Key(KEY_A, true, true, 0),
                Call::Key(KEY_A, false, false, 0),
            ]
        );
    }

    #[test]
    fn test_auto_repeat_reaches_the_injector_as_repeats_and_one_release_lifts_it() {
        let mut c = controller();
        c.handle(&key(USAGE_LEFT_SHIFT, true));
        c.handle(&key(USAGE_A, true));
        c.handle(&key(USAGE_A, true));
        c.handle(&key(USAGE_A, true));
        c.handle(&key(USAGE_A, false));
        c.handle(&key(USAGE_LEFT_SHIFT, false));
        let shift = flags_with(&[USAGE_LEFT_SHIFT]);
        assert_eq!(
            calls(&c),
            [
                Call::Key(KEY_SHIFT, true, false, shift),
                Call::Key(KEY_A, true, false, shift),
                Call::Key(KEY_A, true, true, shift),
                Call::Key(KEY_A, true, true, shift),
                Call::Key(KEY_A, false, false, shift),
                Call::Key(KEY_SHIFT, false, false, 0),
            ]
        );
        // The single release left nothing held.
        assert!(c.held.is_empty());
    }

    /// The viewer sends Caps Lock as a press and a release per toggle, on
    /// every viewer OS. The press toggles the lock, the release only lifts
    /// the key, and a repeated press while it is held toggles nothing.
    #[test]
    fn test_caps_lock_toggles_once_per_press_and_release() {
        let mut c = controller();
        let caps = flags_with(&[USAGE_CAPS_LOCK]);
        c.handle(&key(USAGE_CAPS_LOCK, true));
        c.handle(&key(USAGE_CAPS_LOCK, true));
        c.handle(&key(USAGE_CAPS_LOCK, false));
        c.handle(&key(USAGE_A, true));
        c.handle(&key(USAGE_A, false));
        c.handle(&key(USAGE_CAPS_LOCK, true));
        c.handle(&key(USAGE_CAPS_LOCK, false));
        c.handle(&key(USAGE_A, true));
        assert_ne!(caps, 0);
        assert_eq!(
            calls(&c),
            [
                Call::Key(KEY_CAPS_LOCK, true, false, caps),
                Call::Key(KEY_CAPS_LOCK, true, true, caps),
                Call::Key(KEY_CAPS_LOCK, false, false, caps),
                Call::Key(KEY_A, true, false, caps),
                Call::Key(KEY_A, false, false, caps),
                Call::Key(KEY_CAPS_LOCK, true, false, 0),
                Call::Key(KEY_CAPS_LOCK, false, false, 0),
                Call::Key(KEY_A, true, false, 0),
            ]
        );
    }

    /// Holds Shift, A, and a double-clicked left button at the display's
    /// top-left corner.
    fn hold_a_bit_of_everything(c: &mut InputController<Recorder>) {
        c.handle(&key(USAGE_LEFT_SHIFT, true));
        c.handle(&key(USAGE_A, true));
        c.handle_at(&btn(MouseButton::Left, true, 0.0, 0.0), at(0));
        c.handle_at(&btn(MouseButton::Left, false, 0.0, 0.0), at(10));
        c.handle_at(&btn(MouseButton::Left, true, 0.0, 0.0), at(20));
    }

    fn released_everything() -> [Call; 3] {
        [
            Call::Button(Button::Left, false, Point::new(100.0, 50.0), 2, 0),
            Call::Key(KEY_A, false, false, 0),
            Call::Key(KEY_SHIFT, false, false, 0),
        ]
    }

    #[test]
    fn test_release_all_lifts_every_button_and_key_once() {
        let mut c = controller();
        hold_a_bit_of_everything(&mut c);
        let before = calls(&c).len();
        c.handle(&ev(Event::ReleaseAll(ReleaseAll {})));
        assert_eq!(calls(&c)[before..], released_everything());
        // Nothing is held any more, so these are all dropped.
        c.release_all();
        c.handle(&key(USAGE_A, false));
        c.handle(&btn(MouseButton::Left, false, 0.0, 0.0));
        assert_eq!(calls(&c).len(), before + 3);
        // The modifiers were cleared too.
        c.handle(&key(USAGE_A, true));
        assert_eq!(calls(&c).last(), Some(&Call::Key(KEY_A, true, false, 0)));
    }

    #[test]
    fn test_dropping_the_controller_releases_everything() {
        let mut c = controller();
        hold_a_bit_of_everything(&mut c);
        let log = Rc::clone(&c.injector().calls);
        let before = log.borrow().len();
        drop(c);
        assert_eq!(log.borrow()[before..], released_everything());
    }

    #[test]
    fn test_releasing_with_nothing_held_sends_nothing() {
        let mut c = controller();
        c.handle(&mv(0.5, 0.5));
        c.release_all();
        let log = Rc::clone(&c.injector().calls);
        drop(c);
        assert_eq!(log.borrow().len(), 1);
    }
}
