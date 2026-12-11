//! The monitors of a Windows host: where each one is on the desktop, which
//! one is the main display, and which one the virtual display driver adds.
//!
//! A display id here is what `--display` and the capture target use: 0 is
//! the main display, and 1, 2, ... are the monitors in the order Windows
//! lists them.

#![allow(unsafe_code)]

use std::mem::size_of;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{BOOL, LPARAM, RECT, TRUE};
use windows::Win32::Graphics::Gdi::{
    ChangeDisplaySettingsExW, EnumDisplayDevicesW, EnumDisplayMonitors, EnumDisplaySettingsW,
    GetMonitorInfoW, CDS_TYPE, DEVMODEW, DISPLAY_DEVICEW, DISP_CHANGE_SUCCESSFUL, DM_PELSHEIGHT,
    DM_PELSWIDTH, ENUM_DISPLAY_SETTINGS_MODE, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW,
};

/// Words in the adapter name of a monitor the Virtual Display Driver made.
const VIRTUAL_ADAPTER_NAMES: [&str; 3] = ["Virtual Display Driver", "IddSampleDriver", "MttVDD"];

/// One monitor on the desktop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Monitor {
    /// The handle Windows Graphics Capture and input use.
    pub handle: isize,
    /// Left edge on the virtual desktop.
    pub x: i32,
    /// Top edge on the virtual desktop.
    pub y: i32,
    /// Width in pixels.
    pub width: i32,
    /// Height in pixels.
    pub height: i32,
    /// Whether this is the main display.
    pub primary: bool,
    /// GDI device name, such as `\\.\DISPLAY2`.
    pub device: String,
    /// Name of the display adapter that drives it.
    pub adapter: String,
}

impl Monitor {
    /// Whether the Virtual Display Driver made this monitor.
    #[must_use]
    pub fn is_virtual(&self) -> bool {
        VIRTUAL_ADAPTER_NAMES
            .iter()
            .any(|name| self.adapter.contains(name))
    }

    /// The `HMONITOR` for Windows APIs.
    #[must_use]
    pub const fn hmonitor(&self) -> HMONITOR {
        HMONITOR(self.handle as *mut core::ffi::c_void)
    }
}

/// Text from a NUL-terminated UTF-16 buffer.
fn wide(text: &[u16]) -> String {
    let end = text.iter().position(|&c| c == 0).unwrap_or(text.len());
    String::from_utf16_lossy(&text[..end])
}

/// A NUL-terminated UTF-16 copy of `text`.
fn to_wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe extern "system" fn collect(monitor: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
    // SAFETY: `data` is the address of the Vec that `monitors` passed in,
    // alive for the whole enumeration.
    let list = unsafe { &mut *(data.0 as *mut Vec<isize>) };
    list.push(monitor.0 as isize);
    TRUE
}

/// The adapter name behind GDI device `device`.
fn adapter_name(device: &str) -> String {
    for index in 0.. {
        let mut info = DISPLAY_DEVICEW {
            cb: u32::try_from(size_of::<DISPLAY_DEVICEW>()).unwrap_or(0),
            ..Default::default()
        };
        // SAFETY: `info` is a writable DISPLAY_DEVICEW with `cb` set.
        if !unsafe { EnumDisplayDevicesW(PCWSTR::null(), index, &mut info, 0) }.as_bool() {
            break;
        }
        if wide(&info.DeviceName) == device {
            return wide(&info.DeviceString);
        }
    }
    String::new()
}

fn describe(handle: isize) -> Option<Monitor> {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = u32::try_from(size_of::<MONITORINFOEXW>()).ok()?;
    // SAFETY: `info` is a MONITORINFOEXW with its size set, which
    // GetMonitorInfoW accepts through its MONITORINFO header.
    let ok = unsafe {
        GetMonitorInfoW(
            HMONITOR(handle as *mut core::ffi::c_void),
            std::ptr::addr_of_mut!(info).cast::<MONITORINFO>(),
        )
    };
    if !ok.as_bool() {
        return None;
    }
    let rect = info.monitorInfo.rcMonitor;
    let device = wide(&info.szDevice);
    Some(Monitor {
        handle,
        x: rect.left,
        y: rect.top,
        width: rect.right - rect.left,
        height: rect.bottom - rect.top,
        // MONITORINFOF_PRIMARY
        primary: info.monitorInfo.dwFlags & 1 != 0,
        adapter: adapter_name(&device),
        device,
    })
}

/// Every monitor on the desktop, in the order Windows lists them.
#[must_use]
pub fn monitors() -> Vec<Monitor> {
    let mut handles: Vec<isize> = Vec::new();
    // SAFETY: the callback only pushes to `handles`, which outlives the call.
    unsafe {
        let _ = EnumDisplayMonitors(
            HDC::default(),
            None,
            Some(collect),
            LPARAM(std::ptr::addr_of_mut!(handles) as isize),
        );
    }
    handles.into_iter().filter_map(describe).collect()
}

/// The monitor with display id `id`: 0 for the main display, otherwise the
/// `id`-th monitor Windows lists.
#[must_use]
pub fn by_id(id: u32) -> Option<Monitor> {
    let list = monitors();
    if id == 0 {
        return list.into_iter().find(|m| m.primary);
    }
    list.into_iter().nth(usize::try_from(id).ok()? - 1)
}

/// The display id of the first monitor the Virtual Display Driver made.
#[must_use]
pub fn virtual_display_id() -> Option<u32> {
    monitors()
        .iter()
        .position(Monitor::is_virtual)
        .and_then(|index| u32::try_from(index + 1).ok())
}

/// The modes `device` offers, as (width, height, refresh rate).
fn modes(device: &str) -> Vec<(u32, u32, u32)> {
    let name = to_wide(device);
    let mut found = Vec::new();
    for index in 0.. {
        let mut mode = DEVMODEW {
            dmSize: u16::try_from(size_of::<DEVMODEW>()).unwrap_or(0),
            ..Default::default()
        };
        // SAFETY: `name` is NUL-terminated and `mode` is a writable DEVMODEW
        // with its size set.
        let ok = unsafe {
            EnumDisplaySettingsW(
                PCWSTR(name.as_ptr()),
                ENUM_DISPLAY_SETTINGS_MODE(index),
                &mut mode,
            )
        };
        if !ok.as_bool() {
            break;
        }
        found.push((mode.dmPelsWidth, mode.dmPelsHeight, mode.dmDisplayFrequency));
    }
    found
}

/// The mode closest to `want` without going over it: the same size if the
/// monitor has it, otherwise the largest that fits.
#[must_use]
pub fn best_mode(available: &[(u32, u32, u32)], want: (u32, u32)) -> Option<(u32, u32)> {
    available
        .iter()
        .map(|&(w, h, _)| (w, h))
        .filter(|&(w, h)| w <= want.0 && h <= want.1)
        .max_by_key(|&(w, h)| u64::from(w) * u64::from(h))
}

/// Sets `monitor` to the mode nearest `width` x `height`. Returns the size
/// it now has.
pub fn set_size(monitor: &Monitor, width: u32, height: u32) -> Option<(u32, u32)> {
    let (w, h) = best_mode(&modes(&monitor.device), (width, height))?;
    if i64::from(w) == i64::from(monitor.width) && i64::from(h) == i64::from(monitor.height) {
        return Some((w, h));
    }
    let name = to_wide(&monitor.device);
    let mode = DEVMODEW {
        dmSize: u16::try_from(size_of::<DEVMODEW>()).ok()?,
        dmPelsWidth: w,
        dmPelsHeight: h,
        dmFields: DM_PELSWIDTH | DM_PELSHEIGHT,
        ..Default::default()
    };
    // SAFETY: `name` is NUL-terminated and `mode` is a DEVMODEW with its
    // size and the fields it sets marked. The change is for this session
    // only (no CDS_UPDATEREGISTRY).
    let result = unsafe {
        ChangeDisplaySettingsExW(PCWSTR(name.as_ptr()), Some(&mode), None, CDS_TYPE(0), None)
    };
    if result == DISP_CHANGE_SUCCESSFUL {
        Some((w, h))
    } else {
        tracing::warn!(device = %monitor.device, width = w, height = h, "Windows refused the display mode");
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_largest_mode_that_fits_is_chosen() {
        let modes = [
            (1920, 1080, 60),
            (2560, 1440, 60),
            (1280, 720, 60),
            (3840, 2160, 60),
        ];
        assert_eq!(best_mode(&modes, (2560, 1600)), Some((2560, 1440)));
        assert_eq!(best_mode(&modes, (1920, 1080)), Some((1920, 1080)));
        assert_eq!(best_mode(&modes, (800, 600)), None);
    }

    #[test]
    fn wide_text_stops_at_nul() {
        let mut buffer = [0u16; 8];
        for (slot, c) in buffer.iter_mut().zip("ab".encode_utf16()) {
            *slot = c;
        }
        assert_eq!(wide(&buffer), "ab");
    }
}
