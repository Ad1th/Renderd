//! Remote mouse and keyboard control: turns local window input into
//! [`InputEvent`](renderd_proto::generated::renderd::InputEvent)s for the host.

pub mod coalesce;
pub mod forward;
pub mod geometry;
pub mod held;
pub mod keymap;
