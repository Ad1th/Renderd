//! Maps the viewer's normalized pointer position to a point on the host.

/// A point in the global display space, in points (not pixels). The origin is
/// the top-left corner of the main display and y grows downward.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    /// Horizontal position.
    pub x: f64,
    /// Vertical position.
    pub y: f64,
}

impl Point {
    /// A point at (`x`, `y`).
    #[must_use]
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
}

/// Where a display sits in the global display space, in points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DisplayBounds {
    /// Left edge.
    pub x: f64,
    /// Top edge.
    pub y: f64,
    /// Width.
    pub width: f64,
    /// Height.
    pub height: f64,
}

impl DisplayBounds {
    /// Bounds with the top-left corner at (`x`, `y`).
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    #[must_use]
    pub const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// Whether the bounds describe a real, finite area.
    #[must_use]
    pub fn is_usable(self) -> bool {
        [self.x, self.y, self.width, self.height]
            .iter()
            .all(|v| v.is_finite())
            && self.width > 0.0
            && self.height > 0.0
    }

    /// The global point at (`nx`, `ny`) of this display, where (0, 0) is its
    /// top-left corner and (1, 1) its bottom-right.
    ///
    /// Values outside 0..1 are clamped, so a drag that leaves the viewer's
    /// window stops at the edge of this display instead of moving onto
    /// another one. The far edges map to the last point inside the display,
    /// because `x + width` is already the first column of its neighbour.
    /// Returns `None` for a NaN or infinite coordinate, or unusable bounds.
    #[must_use]
    pub fn to_global(self, nx: f32, ny: f32) -> Option<Point> {
        if !nx.is_finite() || !ny.is_finite() || !self.is_usable() {
            return None;
        }
        let span = |extent: f64| (extent - 1.0).max(0.0);
        let x = f64::from(nx.clamp(0.0, 1.0)).mul_add(span(self.width), self.x);
        let y = f64::from(ny.clamp(0.0, 1.0)).mul_add(span(self.height), self.y);
        Some(Point::new(x, y))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAIN: DisplayBounds = DisplayBounds::new(0.0, 0.0, 1920.0, 1080.0);

    fn close(a: Point, b: Point) -> bool {
        (a.x - b.x).abs() < 1e-9 && (a.y - b.y).abs() < 1e-9
    }

    #[test]
    fn test_corners_and_centre_of_the_main_display() {
        assert_eq!(MAIN.to_global(0.0, 0.0), Some(Point::new(0.0, 0.0)));
        assert_eq!(MAIN.to_global(1.0, 1.0), Some(Point::new(1919.0, 1079.0)));
        assert!(close(
            MAIN.to_global(0.5, 0.5).unwrap(),
            Point::new(959.5, 539.5)
        ));
    }

    #[test]
    fn test_offset_display_adds_its_origin() {
        // A virtual display to the left of and above the main one.
        let left = DisplayBounds::new(-2560.0, -200.0, 2560.0, 1440.0);
        assert_eq!(left.to_global(0.0, 0.0), Some(Point::new(-2560.0, -200.0)));
        assert_eq!(left.to_global(1.0, 1.0), Some(Point::new(-1.0, 1239.0)));
    }

    #[test]
    fn test_out_of_range_coordinates_clamp_to_the_edge() {
        assert_eq!(MAIN.to_global(-0.5, 2.0), Some(Point::new(0.0, 1079.0)));
        assert_eq!(MAIN.to_global(7.0, -1e9), Some(Point::new(1919.0, 0.0)));
    }

    #[test]
    fn test_non_finite_coordinates_are_rejected() {
        assert_eq!(MAIN.to_global(f32::NAN, 0.5), None);
        assert_eq!(MAIN.to_global(0.5, f32::INFINITY), None);
        assert_eq!(MAIN.to_global(f32::NEG_INFINITY, 0.5), None);
    }

    #[test]
    fn test_unusable_bounds_are_rejected() {
        assert_eq!(
            DisplayBounds::new(0.0, 0.0, 0.0, 1080.0).to_global(0.5, 0.5),
            None
        );
        assert_eq!(
            DisplayBounds::new(f64::NAN, 0.0, 10.0, 10.0).to_global(0.5, 0.5),
            None
        );
        // A display one point wide still has a point to land on.
        assert_eq!(
            DisplayBounds::new(5.0, 5.0, 1.0, 1.0).to_global(1.0, 1.0),
            Some(Point::new(5.0, 5.0))
        );
    }
}
