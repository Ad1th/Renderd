//! Remote input on a Linux host, through the desktop's Remote Desktop portal.
//!
//! A Wayland application cannot post input by itself. When remote input is
//! on, the host opens the screen through the xdg-desktop-portal's Remote
//! Desktop interface instead of the plain screencast one, so the desktop
//! asks the user once for the screen and the keyboard and pointer together.
//! The portal session lives on the capture's portal thread; this module
//! holds the handle that thread publishes, the requests it serves, and the
//! [`LinuxInjector`] that turns the controller's calls into those requests.
//!
//! Everything but the published handle is pure, so the coordinate and
//! scroll rules are tested without a desktop.

use std::sync::Mutex;

use tokio::sync::mpsc::UnboundedSender;

use super::evdev_keymap::evdev_button;
use super::geometry::{DisplayBounds, Point};
use super::state::{Button, ScrollAccumulator};
use super::InputInjector;

/// A scroll axis of the portal's discrete scroll call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollAxis {
    /// Up and down.
    Vertical,
    /// Left and right.
    Horizontal,
}

/// One input call for the portal thread to make on its session.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PortalRequest {
    /// Puts the pointer at (`x`, `y`) in the stream's logical coordinates.
    Motion { x: f64, y: f64 },
    /// Presses or releases the evdev button `code`.
    Button { code: i32, pressed: bool },
    /// Presses or releases the evdev key `code`.
    Key { code: i32, pressed: bool },
    /// Smooth scroll by (`dx`, `dy`) in the portal's sense: positive
    /// scrolls down and right.
    Axis { dx: f64, dy: f64 },
    /// Wheel scroll by whole `steps` on `axis`; positive scrolls down or
    /// right.
    AxisDiscrete { axis: ScrollAxis, steps: i32 },
}

/// Merges runs of pointer moves into their last move.
///
/// The portal thread makes one D-Bus call per request and waits for each,
/// so a burst of moves queued behind a slow call would replay the pointer's
/// whole path late. Only where it ends up matters; buttons, keys and
/// scrolls keep their place, so a drag still presses, moves and releases in
/// order.
#[must_use]
pub fn coalesce(requests: Vec<PortalRequest>) -> Vec<PortalRequest> {
    let mut out: Vec<PortalRequest> = Vec::with_capacity(requests.len());
    for request in requests {
        if let (PortalRequest::Motion { .. }, Some(PortalRequest::Motion { .. })) =
            (request, out.last())
        {
            out.pop();
        }
        out.push(request);
    }
    out
}

/// The portal's smooth scroll delta for the protocol's (`dx`, `dy`).
///
/// In the protocol a positive `dy` moves the content down (the wheel turned
/// away from the user) and a positive `dx` moves it right. Wayland's axis
/// is the other way round: positive scrolls down and right, which moves the
/// content up and left. So both flip.
#[must_use]
pub fn portal_axis(dx: f32, dy: f32) -> (f64, f64) {
    (-f64::from(dx), -f64::from(dy))
}

/// The portal's discrete scroll steps for whole protocol lines (`dx`, `dy`):
/// the vertical axis first, then the horizontal, each left out when zero,
/// with the sign flipped as in [`portal_axis`].
#[must_use]
pub fn portal_steps(dx: i32, dy: i32) -> Vec<PortalRequest> {
    [(ScrollAxis::Vertical, dy), (ScrollAxis::Horizontal, dx)]
        .into_iter()
        .filter(|&(_, steps)| steps != 0)
        .map(|(axis, steps)| PortalRequest::AxisDiscrete {
            axis,
            steps: steps.saturating_neg(),
        })
        .collect()
}

/// The stream's logical size as the injector's bounds, or `None` when the
/// portal did not report a usable one.
///
/// The portal places the pointer in the stream's logical coordinate space,
/// which starts at (0, 0) at the stream's top-left corner whatever the
/// monitor's place in the desktop.
#[must_use]
pub fn stream_bounds(size: Option<(i32, i32)>) -> Option<DisplayBounds> {
    let (width, height) = size?;
    let bounds = DisplayBounds::new(0.0, 0.0, f64::from(width), f64::from(height));
    bounds.is_usable().then_some(bounds)
}

/// What the portal granted for input, published by the portal thread while
/// its session is open.
#[derive(Debug, Clone)]
pub struct PortalInput {
    /// Where the portal thread takes requests.
    pub requests: UnboundedSender<PortalRequest>,
    /// The stream's logical size, if the portal reported one.
    pub size: Option<(i32, i32)>,
    /// Whether the user let the session use both keyboard and pointer.
    pub granted: bool,
}

/// The open portal session's input handle, with the number it was
/// published under so a closing session withdraws only its own.
static PUBLISHED: Mutex<Option<(u64, PortalInput)>> = Mutex::new(None);

/// Makes `input` the handle injectors use, replacing any earlier one.
/// Returns the number to [`withdraw`] it with.
pub fn publish(input: PortalInput) -> u64 {
    let mut published = PUBLISHED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let id = published.as_ref().map_or(1, |(id, _)| id.wrapping_add(1));
    *published = Some((id, input));
    id
}

/// Withdraws the handle published as `id`, when it is still the current one.
pub fn withdraw(id: u64) {
    let mut published = PUBLISHED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if published
        .as_ref()
        .is_some_and(|(current, _)| *current == id)
    {
        *published = None;
    }
}

/// The handle of the open portal session, if one is open.
fn current() -> Option<PortalInput> {
    PUBLISHED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
        .map(|(_, input)| input.clone())
}

/// Told to the user when the desktop has no way to take remote input.
pub const NO_PORTAL_HELP: &str = "this desktop offers no Remote Desktop portal with keyboard and \
     pointer control. Remote input on Linux needs a Wayland session of GNOME or KDE Plasma with \
     xdg-desktop-portal and its desktop backend (xdg-desktop-portal-gnome or \
     xdg-desktop-portal-kde) installed; X11 sessions without a portal are not supported";

/// Told to the user when they turned control down in the sharing dialog.
pub const NOT_GRANTED_HELP: &str = "the desktop shares the screen but did not grant keyboard and \
     pointer control. Allow remote interaction in the desktop's sharing dialog when the viewer \
     connects next";

/// Checks that this host may post input events.
///
/// While a portal session is open, that is whether its user granted the
/// keyboard and pointer. Before one is open (the host decides on input
/// before it opens the screen) it is whether the desktop offers a Remote
/// Desktop portal that can grant them; the user answers in the sharing
/// dialog that follows.
pub fn check_permission() -> Result<(), String> {
    match current() {
        Some(input) if input.granted => Ok(()),
        Some(_) => Err(NOT_GRANTED_HELP.to_string()),
        None => crate::capture::probe_remote_desktop(),
    }
}

/// The injector for the open portal session.
pub fn injector() -> Result<LinuxInjector, String> {
    let Some(input) = current() else {
        return Err(format!(
            "no Remote Desktop portal session is open for this capture: {NO_PORTAL_HELP}"
        ));
    };
    if !input.granted {
        return Err(NOT_GRANTED_HELP.to_string());
    }
    Ok(LinuxInjector::new(input.requests, input.size))
}

/// Replays input through the portal thread's Remote Desktop session.
///
/// Pointer positions are in the stream's logical coordinates, so the
/// pointer lands on the shared monitor whatever its place in the desktop.
/// The macOS modifier flags are ignored: the portal tracks the modifiers
/// from the key presses themselves.
#[derive(Debug)]
pub struct LinuxInjector {
    requests: UnboundedSender<PortalRequest>,
    size: Option<(i32, i32)>,
    lines: ScrollAccumulator,
}

impl LinuxInjector {
    /// An injector that sends to `requests`, for a stream of logical `size`.
    #[must_use]
    pub fn new(requests: UnboundedSender<PortalRequest>, size: Option<(i32, i32)>) -> Self {
        Self {
            requests,
            size,
            lines: ScrollAccumulator::default(),
        }
    }

    fn send(&self, request: PortalRequest) {
        // A closed channel means the portal session ended; the capture
        // stops with it and the session follows.
        let _ = self.requests.send(request);
    }
}

impl InputInjector for LinuxInjector {
    fn bounds(&self) -> Option<DisplayBounds> {
        if self.requests.is_closed() {
            return None;
        }
        stream_bounds(self.size)
    }

    fn move_to(&mut self, p: Point, _dragging: Option<Button>, _flags: u64) {
        self.send(PortalRequest::Motion { x: p.x, y: p.y });
    }

    fn button(&mut self, b: Button, down: bool, p: Point, _click_count: i64, _flags: u64) {
        // The compositor counts double clicks itself, from the timing.
        self.send(PortalRequest::Motion { x: p.x, y: p.y });
        self.send(PortalRequest::Button {
            code: evdev_button(b),
            pressed: down,
        });
    }

    fn scroll(&mut self, dx: f32, dy: f32, precise: bool, _flags: u64) {
        if precise {
            let (dx, dy) = portal_axis(dx, dy);
            self.send(PortalRequest::Axis { dx, dy });
            return;
        }
        let (steps_x, steps_y) = self.lines.add(dx, dy, false);
        for request in portal_steps(steps_x, steps_y) {
            self.send(request);
        }
    }

    fn key(&mut self, keycode: u16, down: bool, repeat: bool, _flags: u64) {
        // The compositor repeats a held key by itself; passing the viewer's
        // repeats on as well would type each one twice.
        if repeat {
            return;
        }
        self.send(PortalRequest::Key {
            code: i32::from(keycode),
            pressed: down,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::evdev_keymap::hid_to_evdev_keycode;
    use crate::input::state::InputController;
    use renderd_proto::generated::renderd::{
        input_event::Event, InputEvent, KeyEvent, MouseButton, PointerButton, PointerMove, Scroll,
    };
    use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};

    fn motion(x: f64, y: f64) -> PortalRequest {
        PortalRequest::Motion { x, y }
    }

    fn drain(rx: &mut UnboundedReceiver<PortalRequest>) -> Vec<PortalRequest> {
        let mut out = Vec::new();
        while let Ok(request) = rx.try_recv() {
            out.push(request);
        }
        out
    }

    fn injector() -> (LinuxInjector, UnboundedReceiver<PortalRequest>) {
        let (tx, rx) = unbounded_channel();
        (LinuxInjector::new(tx, Some((1920, 1080))), rx)
    }

    #[test]
    fn test_scroll_flips_to_the_wayland_sense() {
        // Wheel away from the user: content down, Wayland scrolls up.
        assert_eq!(portal_axis(0.0, 3.0), (-0.0, -3.0));
        // Content moves right: Wayland scrolls left.
        assert_eq!(portal_axis(2.5, 0.0), (-2.5, -0.0));
        assert_eq!(portal_axis(-1.0, -4.0), (1.0, 4.0));
    }

    #[test]
    fn test_line_scroll_becomes_discrete_steps() {
        assert_eq!(portal_steps(0, 0), []);
        assert_eq!(
            portal_steps(0, 2),
            [PortalRequest::AxisDiscrete {
                axis: ScrollAxis::Vertical,
                steps: -2
            }]
        );
        assert_eq!(
            portal_steps(-1, 3),
            [
                PortalRequest::AxisDiscrete {
                    axis: ScrollAxis::Vertical,
                    steps: -3
                },
                PortalRequest::AxisDiscrete {
                    axis: ScrollAxis::Horizontal,
                    steps: 1
                },
            ]
        );
        assert_eq!(
            portal_steps(i32::MIN, 0),
            [PortalRequest::AxisDiscrete {
                axis: ScrollAxis::Horizontal,
                steps: i32::MAX
            }]
        );
    }

    #[test]
    fn test_bounds_are_the_stream_logical_size() {
        assert_eq!(
            stream_bounds(Some((2560, 1440))),
            Some(DisplayBounds::new(0.0, 0.0, 2560.0, 1440.0))
        );
        assert_eq!(stream_bounds(None), None);
        assert_eq!(stream_bounds(Some((0, 1080))), None);
        assert_eq!(stream_bounds(Some((1920, -1))), None);
    }

    #[test]
    fn test_runs_of_moves_keep_only_the_last() {
        let press = PortalRequest::Button {
            code: 0x110,
            pressed: true,
        };
        let key = PortalRequest::Key {
            code: 30,
            pressed: true,
        };
        let requests = vec![
            motion(1.0, 1.0),
            motion(2.0, 2.0),
            press,
            motion(3.0, 3.0),
            motion(4.0, 4.0),
            motion(5.0, 5.0),
            key,
            motion(6.0, 6.0),
        ];
        assert_eq!(
            coalesce(requests),
            [
                motion(2.0, 2.0),
                press,
                motion(5.0, 5.0),
                key,
                motion(6.0, 6.0)
            ]
        );
        assert_eq!(coalesce(Vec::new()), []);
    }

    #[test]
    fn test_clicks_move_then_press_with_evdev_buttons() {
        let (mut inj, mut rx) = injector();
        inj.button(Button::Right, true, Point::new(10.0, 20.0), 2, 0xFFFF);
        inj.button(Button::Back, false, Point::new(11.0, 21.0), 1, 0);
        assert_eq!(
            drain(&mut rx),
            [
                motion(10.0, 20.0),
                PortalRequest::Button {
                    code: 0x111,
                    pressed: true
                },
                motion(11.0, 21.0),
                PortalRequest::Button {
                    code: 0x113,
                    pressed: false
                },
            ]
        );
    }

    #[test]
    fn test_key_repeats_are_left_to_the_compositor() {
        let (mut inj, mut rx) = injector();
        inj.key(30, true, false, 0);
        inj.key(30, true, true, 0);
        inj.key(30, false, false, 0);
        assert_eq!(
            drain(&mut rx),
            [
                PortalRequest::Key {
                    code: 30,
                    pressed: true
                },
                PortalRequest::Key {
                    code: 30,
                    pressed: false
                },
            ]
        );
    }

    #[test]
    fn test_line_fractions_carry_and_precise_passes_through() {
        let (mut inj, mut rx) = injector();
        inj.scroll(0.0, 0.5, false, 0);
        assert_eq!(drain(&mut rx), []);
        inj.scroll(0.0, 0.5, false, 0);
        assert_eq!(
            drain(&mut rx),
            [PortalRequest::AxisDiscrete {
                axis: ScrollAxis::Vertical,
                steps: -1
            }]
        );
        inj.scroll(12.0, -7.5, true, 0);
        assert_eq!(drain(&mut rx), [PortalRequest::Axis { dx: -12.0, dy: 7.5 }]);
    }

    #[test]
    fn test_a_closed_session_has_no_bounds() {
        let (inj, rx) = injector();
        assert!(inj.bounds().is_some());
        drop(rx);
        assert_eq!(inj.bounds(), None);
    }

    #[test]
    fn test_controller_replays_viewer_input_through_the_portal() {
        let (inj, mut rx) = injector();
        let mut c = InputController::new(inj).with_keymap(hid_to_evdev_keycode);
        let ev = |event| InputEvent { event: Some(event) };
        c.handle(&ev(Event::PointerMove(PointerMove { x: 0.5, y: 1.0 })));
        c.handle(&ev(Event::PointerButton(PointerButton {
            button: MouseButton::Left as i32,
            pressed: true,
            x: 0.0,
            y: 0.0,
        })));
        c.handle(&ev(Event::Key(KeyEvent {
            usage: 0xE1,
            pressed: true,
        })));
        c.handle(&ev(Event::Scroll(Scroll {
            dx: 0.0,
            dy: 1.0,
            precise: false,
        })));
        drop(c);
        assert_eq!(
            drain(&mut rx),
            [
                motion(959.5, 1079.0),
                motion(0.0, 0.0),
                PortalRequest::Button {
                    code: 0x110,
                    pressed: true
                },
                PortalRequest::Key {
                    code: 42,
                    pressed: true
                },
                PortalRequest::AxisDiscrete {
                    axis: ScrollAxis::Vertical,
                    steps: -1
                },
                // Dropping the controller releases what is held.
                motion(0.0, 0.0),
                PortalRequest::Button {
                    code: 0x110,
                    pressed: false
                },
                PortalRequest::Key {
                    code: 42,
                    pressed: false
                },
            ]
        );
    }

    #[test]
    fn test_only_the_current_handle_is_withdrawn() {
        // The registry is process wide and other tests ask for permission
        // concurrently, so nothing here is ever granted.
        let (tx, _rx) = unbounded_channel();
        let input = PortalInput {
            requests: tx,
            size: Some((800, 600)),
            granted: false,
        };
        let first = publish(input.clone());
        let second = publish(PortalInput {
            size: Some((1024, 768)),
            ..input
        });
        assert_ne!(first, second);
        withdraw(first);
        assert!(current().is_some_and(|input| input.size == Some((1024, 768))));
        assert_eq!(check_permission(), Err(NOT_GRANTED_HELP.to_string()));
        assert!(super::injector().is_err());
        withdraw(second);
        assert!(current().is_none());
    }
}
