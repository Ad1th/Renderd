//! Posts the viewer's input as CoreGraphics events on macOS.
//!
//! Events go to the HID event tap, the same place a real mouse and keyboard
//! deliver to, so they reach whatever app is under the pointer or has
//! focus. Posting needs the Accessibility permission.

#![allow(unsafe_code)]

use std::ffi::c_void;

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
    fn CFRelease(cf: CFTypeRef);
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
