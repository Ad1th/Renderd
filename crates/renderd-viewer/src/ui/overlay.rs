//! The message shown over the last picture while the viewer reconnects.
//!
//! The window title says it too, but a fullscreen window has no title.

use crate::decoder::{DecodedFrame, PixelFormat};
use crate::state::ConnectionState;

/// The message as text, for the window title.
pub const RECONNECTING: &str = "Reconnecting to host...";

/// [`RECONNECTING`] drawn white on black, one byte per pixel, for a display
/// with a scale factor of 2.
const MASK: &[u8] = include_bytes!("../../assets/reconnecting-560x96.gray");
const MASK_WIDTH: usize = 560;
const MASK_HEIGHT: usize = 96;

/// Box and text colours, as B, G, R.
const BACKGROUND: [u8; 3] = [0x0D, 0x0D, 0x0D];
const TEXT: [u8; 3] = [0xFF, 0xF3, 0xE6];

/// Whether the reconnecting message is up.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StatusOverlay {
    visible: bool,
}

impl StatusOverlay {
    /// Creates a hidden overlay.
    #[must_use]
    pub const fn new() -> Self {
        Self { visible: false }
    }

    /// Returns whether the message is up.
    #[must_use]
    pub const fn is_visible(self) -> bool {
        self.visible
    }

    /// Follows the connection. Once up, the message stays through every retry,
    /// until a session is running again.
    pub const fn update_from_state(&mut self, state: ConnectionState) {
        match state {
            ConnectionState::Reconnecting => self.visible = true,
            ConnectionState::Connected | ConnectionState::Disconnected => self.visible = false,
            ConnectionState::Discovering | ConnectionState::Handshaking => {}
        }
    }

    /// The message as a small BGRA picture for a display with `scale_factor`,
    /// or `None` while it is down.
    #[must_use]
    pub fn picture(self, scale_factor: f64) -> Option<DecodedFrame> {
        self.visible
            .then(|| draw(if scale_factor < 1.5 { 2 } else { 1 }))
    }
}

/// Colours the mask, averaging each `shrink` x `shrink` block into one pixel.
#[allow(clippy::cast_possible_truncation)]
fn draw(shrink: usize) -> DecodedFrame {
    let (width, height) = (MASK_WIDTH / shrink, MASK_HEIGHT / shrink);
    let mut buffer = Vec::with_capacity(width * height * 4);
    for y in 0..height {
        for x in 0..width {
            let sum: usize = (0..shrink * shrink)
                .map(|i| {
                    let (dx, dy) = (i % shrink, i / shrink);
                    usize::from(MASK[(y * shrink + dy) * MASK_WIDTH + x * shrink + dx])
                })
                .sum();
            let ink = sum / (shrink * shrink);
            for (back, text) in BACKGROUND.into_iter().zip(TEXT) {
                let mixed = usize::from(back) * (255 - ink) + usize::from(text) * ink;
                buffer.push((mixed / 255) as u8);
            }
            buffer.push(0xFF);
        }
    }
    DecodedFrame {
        frame_id: 0,
        pts_ns: 0,
        width: width as u32,
        height: height as u32,
        format: PixelFormat::Bgra8,
        buffer,
        decode_duration: std::time::Duration::ZERO,
        gpu: None,
    }
}

/// Top-left corner that centres `picture` in `target`, or `None` when it does
/// not fit.
#[must_use]
pub fn centred(picture: (u32, u32), target: (u32, u32)) -> Option<(u32, u32)> {
    Some((
        target.0.checked_sub(picture.0)? / 2,
        target.1.checked_sub(picture.1)? / 2,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_message_stays_up_until_a_session_runs() {
        let mut overlay = StatusOverlay::new();
        // Before the first session there is no picture to cover.
        overlay.update_from_state(ConnectionState::Handshaking);
        assert!(!overlay.is_visible());
        assert!(overlay.picture(1.0).is_none());

        for state in [
            ConnectionState::Reconnecting,
            ConnectionState::Discovering,
            ConnectionState::Handshaking,
        ] {
            overlay.update_from_state(state);
            assert!(overlay.is_visible(), "{state:?}");
        }
        overlay.update_from_state(ConnectionState::Connected);
        assert!(!overlay.is_visible());
    }

    #[test]
    fn test_picture_follows_the_display_scale() {
        let mut overlay = StatusOverlay::new();
        overlay.update_from_state(ConnectionState::Reconnecting);
        for (scale, size) in [(1.0, (280, 48)), (2.0, (560, 96))] {
            let picture = overlay.picture(scale).unwrap();
            assert_eq!((picture.width, picture.height), size);
            assert_eq!(picture.buffer.len(), (size.0 * size.1 * 4) as usize);
            let pixels = || picture.buffer.chunks_exact(4);
            assert_eq!(pixels().next().unwrap(), [0x0D, 0x0D, 0x0D, 0xFF]);
            assert!(pixels().any(|p| p[0] > 0xC0), "no text at {scale}");
        }
    }

    #[test]
    fn test_centred_only_when_it_fits() {
        assert_eq!(centred((280, 48), (1280, 800)), Some((500, 376)));
        assert_eq!(centred((280, 48), (280, 48)), Some((0, 0)));
        assert_eq!(centred((280, 48), (200, 800)), None);
    }
}
