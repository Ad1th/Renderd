//! Platform-independent Windows pointer and wheel conversions.

use super::{state::ScrollAccumulator, DisplayBounds, Point};

/// Converts desktop coordinates to the absolute Windows mouse range.
pub fn absolute_point(p: Point, bounds: DisplayBounds) -> Option<(i32, i32)> {
    if !bounds.is_usable() || !p.x.is_finite() || !p.y.is_finite() {
        return None;
    }
    let axis = |position: f64, origin: f64, size: f64| {
        let value = ((position - origin) / (size - 1.0).max(1.0) * 65535.0)
            .clamp(0.0, 65535.0)
            .round();
        // The rounded value is within the Windows absolute coordinate range.
        #[expect(clippy::cast_possible_truncation)]
        let value = value as i32;
        value
    };
    Some((
        axis(p.x, bounds.x, bounds.width),
        axis(p.y, bounds.y, bounds.height),
    ))
}

/// Accumulates wheel units. One line is 120 units; 40 points make a line.
/// Windows positive horizontal wheel movement scrolls right, moving content left,
/// so protocol horizontal movement has the opposite sign.
#[derive(Default)]
pub struct Wheel(ScrollAccumulator);

impl Wheel {
    pub fn add(&mut self, dx: f32, dy: f32, precise: bool) -> (i32, i32) {
        let scale = if precise { 3.0 } else { 120.0 };
        let (x, y) = self.0.add(dx * scale, dy * scale, precise);
        (x.saturating_neg(), y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn absolute_virtual_desktop() {
        let b = DisplayBounds::new(-100.0, -50.0, 200.0, 101.0);
        assert_eq!(absolute_point(Point::new(-100.0, -50.0), b), Some((0, 0)));
        assert_eq!(
            absolute_point(Point::new(99.0, 50.0), b),
            Some((65535, 65535))
        );
        assert_eq!(
            absolute_point(Point::new(-500.0, 200.0), b),
            Some((0, 65535))
        );
        assert_eq!(absolute_point(Point::new(f64::NAN, 0.0), b), None);
    }
    #[test]
    fn wheel_units_and_remainders() {
        let mut w = Wheel::default();
        assert_eq!(w.add(1.0, 1.0, false), (-120, 120));
        assert_eq!(w.add(0.1, -0.1, true), (0, 0));
        assert_eq!(w.add(0.3, -0.3, true), (-1, -1));
        assert_eq!(w.add(40.0, -40.0, true), (-120, -120));
    }
}
