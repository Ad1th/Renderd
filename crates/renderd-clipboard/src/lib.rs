//! Clipboard sync between a Renderd host and its viewer.
//!
//! Each side runs a [`ClipboardSync`] while `SessionConfig.clipboard_enabled`
//! is on. It owns the computer's clipboard on one thread, polls it about every
//! 300 ms, and sends each change to the peer as a `ClipboardUpdate` on
//! Stream 0. Updates from the peer go the other way through
//! [`ClipboardSync::apply`].
//!
//! - [`content`] — what can be on the clipboard, size limits, PNG coding
//! - [`engine`] — the platform-free sync rules: echo suppression and sequence
//!   numbers
//! - [`service`] — the clipboard thread and the system clipboard backend

pub mod content;
pub mod engine;
pub mod service;

pub use content::{ClipContent, Rejected, MAX_DECODED_IMAGE_BYTES, MAX_IMAGE_SIDE, MAX_WIRE_BYTES};
pub use engine::{ApplyOutcome, ClipboardBackend, SyncEngine};
pub use service::ClipboardSync;
