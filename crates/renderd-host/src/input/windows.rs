//! Posts input to the Windows virtual desktop with `SendInput`.

#![allow(unsafe_code)]

use super::{
    win_input::{absolute_point, Wheel},
    win_scancode::PAUSE,
    Button, DisplayBounds, InputInjector, Point,
};
use std::mem::size_of;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYBD_EVENT_FLAGS,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, MOUSEEVENTF_ABSOLUTE,
    MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN,
    MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
    MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, MOUSEINPUT,
    MOUSE_EVENT_FLAGS, VIRTUAL_KEY, VK_PAUSE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
    XBUTTON1, XBUTTON2,
};

#[derive(Default)]
pub struct WindowsInjector {
    wheel: Wheel,
    /// The display the viewer sees (see `win_display`): 0 for the main one.
    display_id: u32,
}

impl WindowsInjector {
    /// An injector for display `display_id`.
    pub fn new(display_id: u32) -> Self {
        Self {
            wheel: Wheel::default(),
            display_id,
        }
    }
}

/// The whole virtual desktop, which absolute mouse positions are measured
/// across.
fn virtual_desktop() -> Option<DisplayBounds> {
    // SAFETY: GetSystemMetrics takes these constant metric indexes.
    let b = unsafe {
        DisplayBounds::new(
            f64::from(GetSystemMetrics(SM_XVIRTUALSCREEN)),
            f64::from(GetSystemMetrics(SM_YVIRTUALSCREEN)),
            f64::from(GetSystemMetrics(SM_CXVIRTUALSCREEN)),
            f64::from(GetSystemMetrics(SM_CYVIRTUALSCREEN)),
        )
    };
    b.is_usable().then_some(b)
}

fn send(input: INPUT) {
    // SAFETY: the slice contains one initialized INPUT of the stated size.
    if unsafe {
        SendInput(
            &[input],
            i32::try_from(size_of::<INPUT>()).expect("INPUT size fits i32"),
        )
    } != 1
    {
        tracing::warn!("SendInput failed; Windows may block input to a higher-integrity process");
    }
}

fn mouse(flags: MOUSE_EVENT_FLAGS, data: u32, x: i32, y: i32) {
    send(INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: x,
                dy: y,
                mouseData: data,
                dwFlags: flags,
                ..Default::default()
            },
        },
    });
}

impl InputInjector for WindowsInjector {
    // The captured monitor, looked up each time so a moved or resized
    // monitor is followed. The whole desktop if it is gone.
    fn bounds(&self) -> Option<DisplayBounds> {
        crate::win_display::by_id(self.display_id)
            .map(|m| {
                DisplayBounds::new(
                    f64::from(m.x),
                    f64::from(m.y),
                    f64::from(m.width),
                    f64::from(m.height),
                )
            })
            .filter(|b| b.is_usable())
            .or_else(virtual_desktop)
    }
    fn move_to(&mut self, p: Point, _dragging: Option<Button>, _flags: u64) {
        if let Some((x, y)) = virtual_desktop().and_then(|b| absolute_point(p, b)) {
            mouse(
                MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                0,
                x,
                y,
            );
        }
    }
    fn button(&mut self, b: Button, down: bool, p: Point, _count: i64, flags: u64) {
        self.move_to(p, None, flags);
        let (kind, data) = match (b, down) {
            (Button::Left, true) => (MOUSEEVENTF_LEFTDOWN, 0),
            (Button::Left, false) => (MOUSEEVENTF_LEFTUP, 0),
            (Button::Right, true) => (MOUSEEVENTF_RIGHTDOWN, 0),
            (Button::Right, false) => (MOUSEEVENTF_RIGHTUP, 0),
            (Button::Middle, true) => (MOUSEEVENTF_MIDDLEDOWN, 0),
            (Button::Middle, false) => (MOUSEEVENTF_MIDDLEUP, 0),
            (Button::Back, true) => (MOUSEEVENTF_XDOWN, u32::from(XBUTTON1)),
            (Button::Back, false) => (MOUSEEVENTF_XUP, u32::from(XBUTTON1)),
            (Button::Forward, true) => (MOUSEEVENTF_XDOWN, u32::from(XBUTTON2)),
            (Button::Forward, false) => (MOUSEEVENTF_XUP, u32::from(XBUTTON2)),
        };
        mouse(kind, data, 0, 0);
    }
    fn scroll(&mut self, dx: f32, dy: f32, precise: bool, _flags: u64) {
        // Positive HWHEEL tilts right and moves content left, so flip x.
        let (x, y) = self.wheel.add(dx, dy, precise);
        if y != 0 {
            mouse(MOUSEEVENTF_WHEEL, u32::from_ne_bytes(y.to_ne_bytes()), 0, 0);
        }
        if x != 0 {
            mouse(
                MOUSEEVENTF_HWHEEL,
                u32::from_ne_bytes(x.to_ne_bytes()),
                0,
                0,
            );
        }
    }
    fn key(&mut self, code: u16, down: bool, _repeat: bool, _flags: u64) {
        let mut flags = if code == PAUSE {
            KEYBD_EVENT_FLAGS(0)
        } else {
            KEYEVENTF_SCANCODE
        };
        if code & 0xff00 == 0xe000 {
            flags |= KEYEVENTF_EXTENDEDKEY;
        }
        if !down {
            flags |= KEYEVENTF_KEYUP;
        }
        let key = KEYBDINPUT {
            wVk: if code == PAUSE {
                VK_PAUSE
            } else {
                VIRTUAL_KEY(0)
            },
            wScan: if code == PAUSE { 0 } else { code & 0xff },
            dwFlags: flags,
            ..Default::default()
        };
        send(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 { ki: key },
        });
    }
}
