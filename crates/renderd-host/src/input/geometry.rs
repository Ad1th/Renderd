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
