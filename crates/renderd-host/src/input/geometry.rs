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

    /// How much of the width and height of a stream of `stream` size this
    /// display fills.
    ///
    /// The display keeps its shape in the stream, so a stream of another
    /// shape has black bars on two sides. Within 2% of the display's shape
    /// there are none, as in the encoder.
    #[must_use]
    pub fn share_of(self, stream: (u32, u32)) -> (f64, f64) {
        let shape = self.width / self.height;
        let stream_shape = f64::from(stream.0) / f64::from(stream.1);
        let filled = |s: f64| if s > 0.0 && s < 0.98 { s } else { 1.0 };
        (filled(shape / stream_shape), filled(stream_shape / shape))
    }

    /// Turns a position in a stream of `stream` size into one on this
    /// display, both from 0 to 1. The display sits in the middle of the
    /// stream; a position on a bar comes out below 0 or above 1.
    #[must_use]
    pub fn on_screen(self, nx: f32, ny: f32, stream: (u32, u32)) -> (f32, f32) {
        let (across, down) = self.share_of(stream);
        #[allow(clippy::cast_possible_truncation)]
        let place = |n: f32, share: f64| ((f64::from(n) - 0.5) / share + 0.5) as f32;
        (place(nx, across), place(ny, down))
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
    fn test_positions_allow_for_the_bars_of_another_shape() {
        let near = |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).abs() + (a.1 - b.1).abs() < 1e-4;
        // 1920x1080 in 1920x1200 fills rows 60 to 1140.
        let tall = (1920, 1200);
        assert!(near(MAIN.on_screen(0.5, 0.5, tall), (0.5, 0.5)));
        assert!(near(MAIN.on_screen(0.25, 60.0 / 1200.0, tall), (0.25, 0.0)));
        assert!(near(MAIN.on_screen(1.0, 1140.0 / 1200.0, tall), (1.0, 1.0)));
        assert!(MAIN.on_screen(0.5, 0.01, tall).1 < 0.0, "on the bar");
        // 4:3 in 16:9 fills three quarters of the width.
        let square = DisplayBounds::new(0.0, 0.0, 1024.0, 768.0);
        assert!(near(square.on_screen(0.125, 0.3, (1920, 1080)), (0.0, 0.3)));
        // The same shape, or a size rounded to 16 pixels, has no bars.
        assert_eq!(MAIN.on_screen(0.2, 0.9, (1280, 720)), (0.2, 0.9));
        assert_eq!(MAIN.on_screen(0.2, 0.9, (960, 544)), (0.2, 0.9));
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
