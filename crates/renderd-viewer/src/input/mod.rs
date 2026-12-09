//! Pure, platform-independent helpers for remote mouse and keyboard control.
//!
//! The viewer turns local winit events into `InputEvent` messages for the
//! host. The pieces here hold no window or network state, so they are tested
//! without a display.

pub mod coalesce;
pub mod geometry;
pub mod held;
pub mod keymap;
