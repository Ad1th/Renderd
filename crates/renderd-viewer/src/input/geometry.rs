//! Where the streamed picture sits in the viewer window, and how a cursor
//! position in the window maps to the normalized picture coordinates that
//! `PointerMove` carries.
//!
//! Every presenter (software, wgpu, D3D11) draws the picture into the
//! aspect-fit rectangle from [`crate::renderer::compute_aspect_fit_rect`] and
//! fills the rest with black bars. [`picture_rect`] calls that same function,
//! so the input mapping cannot drift from what is on screen.

use crate::renderer::compute_aspect_fit_rect;

/// The rectangle, in window physical pixels, that the picture is drawn into.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PictureRect {
    /// Left edge.
    pub x: f64,
    /// Top edge.
    pub y: f64,
    /// Width; 0 when nothing is drawn.
    pub w: f64,
    /// Height; 0 when nothing is drawn.
    pub h: f64,
}

impl PictureRect {
    /// True when the rectangle covers no pixels.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.w <= 0.0 || self.h <= 0.0
    }
}

/// Returns where a `picture` (width, height) is drawn in a window whose
/// inner size is `window` (width, height), both in physical pixels.
///
/// Mirrors `renderer::compute_aspect_fit_rect`: the picture is scaled to fit
/// and centered, with bars on the long sides. A zero-sized window or picture
/// gives an empty rectangle, as nothing is drawn.
#[must_use]
pub fn picture_rect(window: (u32, u32), picture: (u32, u32)) -> PictureRect {
    if window.0 == 0 || window.1 == 0 || picture.0 == 0 || picture.1 == 0 {
        return PictureRect {
            x: 0.0,
            y: 0.0,
            w: 0.0,
            h: 0.0,
        };
    }
    let (x, y, w, h) = compute_aspect_fit_rect(picture.0, picture.1, window.0, window.1);
    PictureRect {
        x: f64::from(x),
        y: f64::from(y),
        w: f64::from(w),
        h: f64::from(h),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_exact_fit_covers_the_window() {
        assert_eq!(
            picture_rect((1920, 1080), (1920, 1080)),
            PictureRect {
                x: 0.0,
                y: 0.0,
                w: 1920.0,
                h: 1080.0
            }
        );
    }
}
