//! Remote input: replays the viewer's mouse and keyboard on the host.
//!
//! The viewer sends `InputEvent`s on the control stream once the host has set
//! `SessionConfig.input_enabled`. Everything here except the platform
//! injector is pure, so the rules for clicks, drags, scrolling and held keys
//! are tested on any machine.

pub mod geometry;
pub mod keymap;
pub mod state;

pub use geometry::{DisplayBounds, Point};
pub use state::Button;

/// Posts synthetic input events to the host's window system.
///
/// `flags` is the `CGEventFlags` bit set of the modifiers held, sent with
/// every event so a click with Command held is a Command-click.
pub trait InputInjector {
    /// Where the captured display sits now, or `None` if it is gone.
    ///
    /// Asked before each pointer event, so the pointer follows the display
    /// when the user rearranges displays during a session.
    fn bounds(&self) -> Option<DisplayBounds>;

    /// Moves the pointer to `p`. With `dragging` set, that button is held and
    /// the move is a drag.
    fn move_to(&mut self, p: Point, dragging: Option<Button>, flags: u64);

    /// Presses or releases `b` at `p`. `click_count` is 1 for a single
    /// click, 2 for the second click of a double click, and so on; a release
    /// repeats the count of its press.
    fn button(&mut self, b: Button, down: bool, p: Point, click_count: i64, flags: u64);

    /// Scrolls by (`dx`, `dy`): lines, or with `precise`, points. Positive
    /// `dy` moves the content down (wheel turned away from the user) and
    /// positive `dx` moves it right, as in the protocol.
    fn scroll(&mut self, dx: f32, dy: f32, precise: bool, flags: u64);

    /// Presses or releases the key with macOS virtual key code `keycode`.
    fn key(&mut self, keycode: u16, down: bool, flags: u64);
}
