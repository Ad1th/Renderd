//! Input state the host keeps per session: held keys and buttons, click
//! counting, scroll limits, and the controller that turns the viewer's
//! `InputEvent`s into injector calls.

use renderd_proto::generated::renderd::MouseButton;

/// A mouse button the host can press.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Button {
    /// Primary button.
    Left,
    /// Secondary button.
    Right,
    /// Wheel button.
    Middle,
    /// Side button that goes back.
    Back,
    /// Side button that goes forward.
    Forward,
}

impl Button {
    /// The button the wire value `raw` names, or `None` for an unknown value.
    #[must_use]
    pub fn from_proto(raw: i32) -> Option<Self> {
        Some(match MouseButton::try_from(raw).ok()? {
            MouseButton::Left => Self::Left,
            MouseButton::Right => Self::Right,
            MouseButton::Middle => Self::Middle,
            MouseButton::Back => Self::Back,
            MouseButton::Forward => Self::Forward,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_buttons_follow_the_wire_values() {
        assert_eq!(Button::from_proto(0), Some(Button::Left));
        assert_eq!(Button::from_proto(1), Some(Button::Right));
        assert_eq!(Button::from_proto(2), Some(Button::Middle));
        assert_eq!(Button::from_proto(3), Some(Button::Back));
        assert_eq!(Button::from_proto(4), Some(Button::Forward));
        assert_eq!(Button::from_proto(5), None);
        assert_eq!(Button::from_proto(-1), None);
    }
}
