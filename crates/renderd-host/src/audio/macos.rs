//! Audio capture on macOS.

use super::AudioSource;

/// The macOS audio source.
///
/// # Errors
/// Always, until macOS capture is built.
pub fn source() -> Result<Box<dyn AudioSource>, String> {
    Err("audio capture on macOS is not built yet".into())
}
