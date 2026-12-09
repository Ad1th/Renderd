//! Remote mouse and keyboard control: turns local window input into
//! [`InputEvent`](renderd_proto::generated::renderd::InputEvent)s for the host.
//!
//! [`forward::InputForwarder`] runs on the UI thread and uses the pure
//! helpers here: [`keymap`] for HID usages, [`geometry`] for where the
//! picture sits in the window, [`coalesce`] to merge pointer moves and
//! [`held`] to know what the host holds down. Its events reach the Stream 0
//! writer task through [`forward::input_channel`].

pub mod coalesce;
pub mod forward;
pub mod geometry;
pub mod held;
pub mod keymap;
