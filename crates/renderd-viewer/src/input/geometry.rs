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

/// Maps a cursor position in window physical pixels to picture coordinates,
/// (0, 0) at the picture's top-left and (1, 1) at its bottom-right.
///
/// Returns `None` when the position is on a black bar or outside the window,
/// or when nothing is drawn.
#[must_use]
#[allow(clippy::cast_possible_truncation)]
pub fn to_normalized(rect: PictureRect, pos: (f64, f64)) -> Option<(f32, f32)> {
    if rect.is_empty() {
        return None;
    }
    let nx = (pos.0 - rect.x) / rect.w;
    let ny = (pos.1 - rect.y) / rect.h;
    if (0.0..=1.0).contains(&nx) && (0.0..=1.0).contains(&ny) {
        Some((nx as f32, ny as f32))
    } else {
        None
    }
}

/// Like [`to_normalized`], but pins positions outside the picture to its
/// nearest edge. Used while a button is held, so a drag that leaves the
/// picture keeps moving the host pointer along the edge.
///
/// With nothing drawn it returns the picture's center.
#[must_use]
#[allow(clippy::cast_possible_truncation)]
pub fn to_normalized_clamped(rect: PictureRect, pos: (f64, f64)) -> (f32, f32) {
    if rect.is_empty() {
        return (0.5, 0.5);
    }
    let nx = ((pos.0 - rect.x) / rect.w).clamp(0.0, 1.0);
    let ny = ((pos.1 - rect.y) / rect.h).clamp(0.0, 1.0);
    (nx as f32, ny as f32)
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

    #[test]
    fn test_exact_fit_maps_corners_and_center() {
        let rect = picture_rect((1920, 1080), (1920, 1080));
        assert_eq!(to_normalized(rect, (0.0, 0.0)), Some((0.0, 0.0)));
        assert_eq!(to_normalized(rect, (960.0, 540.0)), Some((0.5, 0.5)));
        assert_eq!(to_normalized(rect, (1920.0, 1080.0)), Some((1.0, 1.0)));
        assert_eq!(to_normalized(rect, (-1.0, 10.0)), None);
        assert_eq!(to_normalized(rect, (10.0, 1081.0)), None);
    }

    #[test]
    fn test_clamped_pins_to_the_nearest_edge() {
        let rect = picture_rect((1920, 1080), (1920, 1080));
        assert_eq!(to_normalized_clamped(rect, (-50.0, 540.0)), (0.0, 0.5));
        assert_eq!(to_normalized_clamped(rect, (960.0, 5000.0)), (0.5, 1.0));
        assert_eq!(to_normalized_clamped(rect, (3000.0, -3.0)), (1.0, 0.0));
        assert_eq!(to_normalized_clamped(rect, (480.0, 270.0)), (0.25, 0.25));
    }

    #[test]
    fn test_pillarbox_centers_horizontally() {
        // 16:9 picture in a 21:9 window: scaled to 2560x1440, 440 px bars.
        let rect = picture_rect((3440, 1440), (1920, 1080));
        assert_eq!(
            rect,
            PictureRect {
                x: 440.0,
                y: 0.0,
                w: 2560.0,
                h: 1440.0
            }
        );
        assert_eq!(to_normalized(rect, (439.0, 720.0)), None);
        assert_eq!(to_normalized(rect, (3001.0, 720.0)), None);
        assert_eq!(to_normalized(rect, (440.0, 720.0)), Some((0.0, 0.5)));
        assert_eq!(to_normalized(rect, (1720.0, 360.0)), Some((0.5, 0.25)));
        assert_eq!(to_normalized_clamped(rect, (100.0, 720.0)), (0.0, 0.5));
        assert_eq!(to_normalized_clamped(rect, (3400.0, 0.0)), (1.0, 0.0));
    }

    #[test]
    fn test_letterbox_centers_vertically() {
        // 16:9 picture in a 5:4 window: scaled to 1280x720, 152 px bars.
        let rect = picture_rect((1280, 1024), (1920, 1080));
        assert_eq!(
            rect,
            PictureRect {
                x: 0.0,
                y: 152.0,
                w: 1280.0,
                h: 720.0
            }
        );
        assert_eq!(to_normalized(rect, (640.0, 100.0)), None);
        assert_eq!(to_normalized(rect, (640.0, 900.0)), None);
        assert_eq!(to_normalized(rect, (640.0, 512.0)), Some((0.5, 0.5)));
        assert_eq!(to_normalized(rect, (0.0, 152.0)), Some((0.0, 0.0)));
        assert_eq!(to_normalized_clamped(rect, (640.0, 1000.0)), (0.5, 1.0));
    }

    #[test]
    fn test_unscaled_picture_in_a_taller_window() {
        // Same width, taller window: not scaled, 60 px bars top and bottom.
        let rect = picture_rect((1920, 1200), (1920, 1080));
        assert_eq!(
            (rect.x, rect.y, rect.w, rect.h),
            (0.0, 60.0, 1920.0, 1080.0)
        );
    }

    #[test]
    fn test_zero_sizes_draw_nothing() {
        for (window, picture) in [
            ((0, 0), (1920, 1080)),
            ((0, 1080), (1920, 1080)),
            ((1920, 0), (1920, 1080)),
            ((1920, 1080), (0, 0)),
            ((1920, 1080), (1920, 0)),
        ] {
            let rect = picture_rect(window, picture);
            assert!(rect.is_empty(), "{window:?} {picture:?}");
            assert_eq!(to_normalized(rect, (0.0, 0.0)), None);
            assert_eq!(to_normalized_clamped(rect, (10.0, 10.0)), (0.5, 0.5));
        }
    }

    #[test]
    fn test_tiny_window_still_draws_a_pixel() {
        // compute_aspect_fit_rect keeps at least one pixel on each side.
        let rect = picture_rect((1, 1), (1920, 1080));
        assert!(!rect.is_empty());
        assert_eq!(to_normalized(rect, (0.0, 0.0)), Some((0.0, 0.0)));
    }
}
