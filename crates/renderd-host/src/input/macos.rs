//! Posts the viewer's input as CoreGraphics events on macOS.
//!
//! Events go to the HID event tap, the same place a real mouse and keyboard
//! deliver to, so they reach whatever app is under the pointer or has
//! focus. Posting needs the Accessibility permission.

#![allow(unsafe_code)]

use std::ffi::c_void;

use super::state::ScrollAccumulator;
use super::{Button, DisplayBounds, InputInjector, Point};

type CGEventRef = *mut c_void;
type CGEventSourceRef = *mut c_void;
type CFTypeRef = *const c_void;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct CGPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct CGSize {
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct CGRect {
    origin: CGPoint,
    size: CGSize,
}

/// `kCGEventSourceStateHIDSystemState`: events look like they came from
/// hardware.
const EVENT_SOURCE_STATE_HID_SYSTEM: i32 = 1;
/// `kCGHIDEventTap`.
const HID_EVENT_TAP: u32 = 0;
/// `kCGMouseEventClickState`.
const FIELD_MOUSE_CLICK_STATE: u32 = 1;
/// `kCGKeyboardEventAutorepeat`: 1 on a key down sent by key repeat.
const FIELD_KEYBOARD_AUTOREPEAT: u32 = 8;
/// `kCGScrollEventUnitPixel`.
const SCROLL_UNIT_PIXEL: u32 = 0;
/// `kCGScrollEventUnitLine`.
const SCROLL_UNIT_LINE: u32 = 1;

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGEventSourceCreate(state: i32) -> CGEventSourceRef;
    fn CGEventCreateMouseEvent(
        source: CGEventSourceRef,
        mouse_type: u32,
        position: CGPoint,
        button: u32,
    ) -> CGEventRef;
    fn CGEventCreateKeyboardEvent(
        source: CGEventSourceRef,
        keycode: u16,
        key_down: bool,
    ) -> CGEventRef;
    fn CGEventCreateScrollWheelEvent2(
        source: CGEventSourceRef,
        units: u32,
        wheel_count: u32,
        wheel1: i32,
        wheel2: i32,
        wheel3: i32,
    ) -> CGEventRef;
    fn CGEventSetFlags(event: CGEventRef, flags: u64);
    fn CGEventSetIntegerValueField(event: CGEventRef, field: u32, value: i64);
    fn CGEventPost(tap: u32, event: CGEventRef);
    fn CGDisplayBounds(display: u32) -> CGRect;
    fn CGMainDisplayID() -> u32;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    static kCFBooleanTrue: CFTypeRef;
    // Only their addresses are used; the sizes match the C structs.
    static kCFTypeDictionaryKeyCallBacks: [usize; 6];
    static kCFTypeDictionaryValueCallBacks: [usize; 5];
    fn CFDictionaryCreate(
        allocator: CFTypeRef,
        keys: *const CFTypeRef,
        values: *const CFTypeRef,
        count: isize,
        key_callbacks: *const c_void,
        value_callbacks: *const c_void,
    ) -> CFTypeRef;
    fn CFRelease(cf: CFTypeRef);
}

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    static kAXTrustedCheckOptionPrompt: CFTypeRef;
    fn AXIsProcessTrustedWithOptions(options: CFTypeRef) -> bool;
}

/// What to tell the user when the Accessibility permission is missing.
pub const ACCESSIBILITY_HELP: &str = "remote input needs the Accessibility permission: \
     allow renderd-host in System Settings > Privacy & Security > Accessibility, \
     then restart the host";

/// Whether this process may post input events.
///
/// The first call in a process also asks macOS to show its Accessibility
/// prompt if the user has not decided yet; later calls only check, so a
/// viewer reconnecting does not raise the prompt again.
pub fn accessibility_trusted() -> bool {
    use std::sync::atomic::{AtomicBool, Ordering};
    static PROMPTED: AtomicBool = AtomicBool::new(false);

    if PROMPTED.swap(true, Ordering::Relaxed) {
        // SAFETY: a null options dictionary means "no prompt".
        return unsafe { AXIsProcessTrustedWithOptions(std::ptr::null()) };
    }
    // SAFETY: the dictionary is built from CoreFoundation constants and
    // released after the call.
    unsafe {
        let keys = [kAXTrustedCheckOptionPrompt];
        let values = [kCFBooleanTrue];
        let options = CFDictionaryCreate(
            std::ptr::null(),
            keys.as_ptr(),
            values.as_ptr(),
            1,
            std::ptr::addr_of!(kCFTypeDictionaryKeyCallBacks).cast(),
            std::ptr::addr_of!(kCFTypeDictionaryValueCallBacks).cast(),
        );
        let trusted = AXIsProcessTrustedWithOptions(options);
        if !options.is_null() {
            CFRelease(options);
        }
        trusted
    }
}

/// `CGEventType` values for mouse events.
mod event_type {
    pub const LEFT_MOUSE_DOWN: u32 = 1;
    pub const LEFT_MOUSE_UP: u32 = 2;
    pub const RIGHT_MOUSE_DOWN: u32 = 3;
    pub const RIGHT_MOUSE_UP: u32 = 4;
    pub const MOUSE_MOVED: u32 = 5;
    pub const LEFT_MOUSE_DRAGGED: u32 = 6;
    pub const RIGHT_MOUSE_DRAGGED: u32 = 7;
    pub const OTHER_MOUSE_DOWN: u32 = 25;
    pub const OTHER_MOUSE_UP: u32 = 26;
    pub const OTHER_MOUSE_DRAGGED: u32 = 27;
}

/// The `CGMouseButton` number of `button`.
const fn cg_button(button: Button) -> u32 {
    match button {
        Button::Left => 0,
        Button::Right => 1,
        Button::Middle => 2,
        Button::Back => 3,
        Button::Forward => 4,
    }
}

/// The event type for pressing (`down`) or releasing `button`.
const fn button_event_type(button: Button, down: bool) -> u32 {
    use event_type::{
        LEFT_MOUSE_DOWN, LEFT_MOUSE_UP, OTHER_MOUSE_DOWN, OTHER_MOUSE_UP, RIGHT_MOUSE_DOWN,
        RIGHT_MOUSE_UP,
    };
    match (button, down) {
        (Button::Left, true) => LEFT_MOUSE_DOWN,
        (Button::Left, false) => LEFT_MOUSE_UP,
        (Button::Right, true) => RIGHT_MOUSE_DOWN,
        (Button::Right, false) => RIGHT_MOUSE_UP,
        (_, true) => OTHER_MOUSE_DOWN,
        (_, false) => OTHER_MOUSE_UP,
    }
}

/// The event type for moving the pointer, dragging with `dragging` if set.
const fn move_event_type(dragging: Option<Button>) -> u32 {
    use event_type::{LEFT_MOUSE_DRAGGED, MOUSE_MOVED, OTHER_MOUSE_DRAGGED, RIGHT_MOUSE_DRAGGED};
    match dragging {
        None => MOUSE_MOVED,
        Some(Button::Left) => LEFT_MOUSE_DRAGGED,
        Some(Button::Right) => RIGHT_MOUSE_DRAGGED,
        Some(_) => OTHER_MOUSE_DRAGGED,
    }
}

/// An owned `CGEvent`, released on drop.
struct Event(CGEventRef);

impl Event {
    /// Takes ownership of `raw`, a `+1` event from a `CGEventCreate*`
    /// call, or returns `None` if the call failed.
    fn from_raw(raw: CGEventRef) -> Option<Self> {
        (!raw.is_null()).then_some(Self(raw))
    }

    /// Sets the click count of a mouse button event.
    fn set_click_state(&self, count: i64) {
        // SAFETY: self.0 is a live CGEvent we own.
        unsafe { CGEventSetIntegerValueField(self.0, FIELD_MOUSE_CLICK_STATE, count) };
    }

    /// Marks a key down as sent by key repeat.
    fn set_autorepeat(&self, repeat: bool) {
        // SAFETY: self.0 is a live CGEvent we own.
        unsafe {
            CGEventSetIntegerValueField(self.0, FIELD_KEYBOARD_AUTOREPEAT, i64::from(repeat));
        };
    }

    /// Posts the event to the HID tap with modifier `flags`.
    fn post(self, flags: u64) {
        // SAFETY: self.0 is a live CGEvent we own; posting does not take
        // our reference, which drop releases.
        unsafe {
            CGEventSetFlags(self.0, flags);
            CGEventPost(HID_EVENT_TAP, self.0);
        }
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: we hold the only reference this type took.
        unsafe { CFRelease(self.0.cast_const()) };
    }
}

/// Posts input on one display through CoreGraphics.
#[derive(Debug)]
pub struct MacInjector {
    /// The display input lands on; 0 follows the main display.
    display_id: u32,
    /// Source that marks events as coming from the HID system, or null for
    /// the default source if it could not be made.
    source: CGEventSourceRef,
    scroll: ScrollAccumulator,
}

// SAFETY: the event source is an immutable CoreFoundation object that
// CoreGraphics allows to be used from any thread, and the injector is only
// used from one thread at a time (`&mut self`).
unsafe impl Send for MacInjector {}

impl MacInjector {
    /// An injector for display `display_id` (0 for the main display).
    ///
    /// # Errors
    /// Fails when the display does not exist.
    pub fn new(display_id: u32) -> Result<Self, String> {
        // SAFETY: plain constructor; a null result is handled.
        let source = unsafe { CGEventSourceCreate(EVENT_SOURCE_STATE_HID_SYSTEM) };
        let injector = Self {
            display_id,
            source,
            scroll: ScrollAccumulator::default(),
        };
        if injector.bounds().is_none() {
            return Err(format!("display {display_id} is not connected"));
        }
        Ok(injector)
    }

    fn mouse_event(&self, kind: u32, p: Point, button: Button) -> Option<Event> {
        let position = CGPoint { x: p.x, y: p.y };
        // SAFETY: the source is ours or null, which CoreGraphics accepts.
        Event::from_raw(unsafe {
            CGEventCreateMouseEvent(self.source, kind, position, cg_button(button))
        })
    }
}

impl Drop for MacInjector {
    fn drop(&mut self) {
        if !self.source.is_null() {
            // SAFETY: the source came from CGEventSourceCreate, +1.
            unsafe { CFRelease(self.source.cast_const()) };
        }
    }
}

impl InputInjector for MacInjector {
    fn bounds(&self) -> Option<DisplayBounds> {
        // SAFETY: plain queries; an unknown display gives an empty rect.
        let rect = unsafe {
            let id = if self.display_id == 0 {
                CGMainDisplayID()
            } else {
                self.display_id
            };
            CGDisplayBounds(id)
        };
        let bounds = DisplayBounds::new(
            rect.origin.x,
            rect.origin.y,
            rect.size.width,
            rect.size.height,
        );
        bounds.is_usable().then_some(bounds)
    }

    fn move_to(&mut self, p: Point, dragging: Option<Button>, flags: u64) {
        // The button of a plain move is ignored by CoreGraphics.
        let button = dragging.unwrap_or(Button::Left);
        if let Some(event) = self.mouse_event(move_event_type(dragging), p, button) {
            event.post(flags);
        }
    }

    fn button(&mut self, b: Button, down: bool, p: Point, click_count: i64, flags: u64) {
        if let Some(event) = self.mouse_event(button_event_type(b, down), p, b) {
            event.set_click_state(click_count);
            event.post(flags);
        }
    }

    /// Scroll signs: the protocol's positive `dy` moves the content down,
    /// which is the wheel turned away from the user. CoreGraphics' first
    /// wheel axis is positive for the same turn, so `dy` goes over as is.
    /// Positive `dx` moves the content right, which is also positive on the
    /// second axis. The deltas say which way the content moves, so the
    /// viewer's wheel scrolls the way it does on its own desktop whatever
    /// the Mac's natural scrolling setting is, as long as macOS does not
    /// flip posted events by that setting (to confirm on a Mac).
    fn scroll(&mut self, dx: f32, dy: f32, precise: bool, flags: u64) {
        let (x, y) = self.scroll.add(dx, dy, precise);
        if x == 0 && y == 0 {
            return;
        }
        let units = if precise {
            SCROLL_UNIT_PIXEL
        } else {
            SCROLL_UNIT_LINE
        };
        // SAFETY: the source is ours or null, which CoreGraphics accepts.
        let raw = unsafe { CGEventCreateScrollWheelEvent2(self.source, units, 2, y, x, 0) };
        if let Some(event) = Event::from_raw(raw) {
            event.post(flags);
        }
    }

    /// A repeat goes out as another key down with the autorepeat field set,
    /// as macOS sends its own key repeat, so apps that ignore repeats (or
    /// act on them differently, like a game or a text field) see the
    /// difference.
    fn key(&mut self, keycode: u16, down: bool, repeat: bool, flags: u64) {
        // SAFETY: the source is ours or null, which CoreGraphics accepts.
        let raw = unsafe { CGEventCreateKeyboardEvent(self.source, keycode, down) };
        if let Some(event) = Event::from_raw(raw) {
            if down {
                event.set_autorepeat(repeat);
            }
            event.post(flags);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_each_button_has_its_own_event_types() {
        assert_eq!(button_event_type(Button::Left, true), 1);
        assert_eq!(button_event_type(Button::Left, false), 2);
        assert_eq!(button_event_type(Button::Right, true), 3);
        assert_eq!(button_event_type(Button::Right, false), 4);
        assert_eq!(button_event_type(Button::Middle, true), 25);
        assert_eq!(button_event_type(Button::Forward, false), 26);
        assert_eq!(move_event_type(None), 5);
        assert_eq!(move_event_type(Some(Button::Left)), 6);
        assert_eq!(move_event_type(Some(Button::Right)), 7);
        assert_eq!(move_event_type(Some(Button::Back)), 27);
        assert_eq!(
            [
                Button::Left,
                Button::Right,
                Button::Middle,
                Button::Back,
                Button::Forward
            ]
            .map(cg_button),
            [0, 1, 2, 3, 4]
        );
    }
}
