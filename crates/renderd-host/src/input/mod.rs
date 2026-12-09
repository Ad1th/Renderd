//! Remote input: replays the viewer's mouse and keyboard on the host.
//!
//! The viewer sends `InputEvent`s on the control stream once the host has set
//! `SessionConfig.input_enabled`. Everything here except the platform
//! injector is pure, so the rules for clicks, drags, scrolling and held keys
//! are tested on any machine.

pub mod geometry;
pub mod keymap;
pub mod state;
