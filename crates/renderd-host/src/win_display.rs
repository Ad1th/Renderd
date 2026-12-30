//! The monitors of a Windows host: where each one is on the desktop, which
//! one is the main display, and which one the virtual display driver adds.
//!
//! A display id here is what `--display` and the capture target use: 0 is
//! the main display, and 1, 2, ... are the monitors in the order Windows
//! lists them.

#![allow(unsafe_code)]

use std::mem::size_of;
use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{BOOL, LPARAM, POINTL, RECT, TRUE};
use windows::Win32::Graphics::Gdi::{
    ChangeDisplaySettingsExW, EnumDisplayDevicesW, EnumDisplayMonitors, EnumDisplaySettingsW,
    GetMonitorInfoW, CDS_NORESET, CDS_TYPE, CDS_UPDATEREGISTRY, DEVMODEW, DISPLAY_DEVICEW,
    DISPLAY_DEVICE_ATTACHED_TO_DESKTOP, DISP_CHANGE_SUCCESSFUL, DM_PELSHEIGHT, DM_PELSWIDTH,
    DM_POSITION, ENUM_DISPLAY_SETTINGS_MODE, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW,
};

/// Words in the adapter name of a monitor the Virtual Display Driver made.
const VIRTUAL_ADAPTER_NAMES: [&str; 3] = ["Virtual Display Driver", "IddSampleDriver", "MttVDD"];

/// How long Windows gets to list a monitor it has just put on the desktop.
const LIST_TIMEOUT: Duration = Duration::from_secs(2);

/// Whether the Virtual Display Driver is behind the adapter called `adapter`.
fn is_virtual_adapter(adapter: &str) -> bool {
    VIRTUAL_ADAPTER_NAMES
        .iter()
        .any(|name| adapter.contains(name))
}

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
        is_virtual_adapter(&self.adapter)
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

/// The `index`-th display device of `parent`, or the `index`-th output of
/// this PC when `parent` is null.
fn display_device(parent: PCWSTR, index: u32) -> Option<DISPLAY_DEVICEW> {
    let mut info = DISPLAY_DEVICEW {
        cb: u32::try_from(size_of::<DISPLAY_DEVICEW>()).unwrap_or(0),
        ..Default::default()
    };
    // SAFETY: `parent` is null or NUL-terminated, and `info` is a writable
    // DISPLAY_DEVICEW with `cb` set.
    unsafe { EnumDisplayDevicesW(parent, index, &mut info, 0) }
        .as_bool()
        .then_some(info)
}

/// Every output of this PC, on the desktop or not.
fn outputs() -> impl Iterator<Item = DISPLAY_DEVICEW> {
    (0..).map_while(|index| display_device(PCWSTR::null(), index))
}

/// The adapter name behind GDI device `device`.
fn adapter_name(device: &str) -> String {
    outputs()
        .find(|output| wide(&output.DeviceName) == device)
        .map_or_else(String::new, |output| wide(&output.DeviceString))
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

/// Puts the virtual monitor on the desktop at about `width` x `height`, if
/// Windows has one that is off it: at `last`, or right of the others.
/// Returns its display id, also when it was there already.
#[must_use]
pub fn show_virtual(width: u32, height: u32, last: Option<(i32, i32)>) -> Option<u32> {
    if let Some(id) = virtual_display_id() {
        return Some(id);
    }
    let device = outputs()
        .filter(|output| (output.StateFlags & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP) == 0)
        .filter(|output| is_virtual_adapter(&wide(&output.DeviceString)))
        // An output without a monitor has nothing to show.
        .find(|output| display_device(PCWSTR(output.DeviceName.as_ptr()), 0).is_some())
        .map(|output| wide(&output.DeviceName))?;
    let modes = modes(&device);
    let size = best_mode(&modes, (width, height))
        .or_else(|| modes.iter().map(|&(w, h, _)| (w, h)).min())
        .unwrap_or((width, height));
    let right = (right_edge(&monitors()), 0);
    if !last.is_some_and(|last| place(&device, last, size)) && !place(&device, right, size) {
        return None;
    }
    let deadline = Instant::now() + LIST_TIMEOUT;
    loop {
        let id = virtual_display_id();
        if id.is_some() || Instant::now() >= deadline {
            return id;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Takes the virtual monitor off the desktop, unless it is the main display.
/// Returns where it was.
pub fn hide_virtual() -> Option<(i32, i32)> {
    let monitor = monitors()
        .into_iter()
        .find(|m| m.is_virtual() && !m.primary)?;
    if !place(&monitor.device, (0, 0), (0, 0)) {
        return None;
    }
    tracing::info!("Took the virtual monitor off the desktop");
    Some((monitor.x, monitor.y))
}

/// The first free column right of every monitor.
fn right_edge(monitors: &[Monitor]) -> i32 {
    monitors.iter().map(|m| m.x + m.width).max().unwrap_or(0)
}

/// Puts output `device` on the desktop at this place and size, or takes it
/// off when the size is 0. Windows remembers it, also after a restart.
fn place(device: &str, (x, y): (i32, i32), (width, height): (u32, u32)) -> bool {
    let name = to_wide(device);
    let mut mode = DEVMODEW {
        dmSize: u16::try_from(size_of::<DEVMODEW>()).unwrap_or(0),
        dmPelsWidth: width,
        dmPelsHeight: height,
        dmFields: DM_POSITION | DM_PELSWIDTH | DM_PELSHEIGHT,
        ..Default::default()
    };
    mode.Anonymous1.Anonymous2.dmPosition = POINTL { x, y };
    // SAFETY: `name` is NUL-terminated and `mode` is a DEVMODEW with its
    // size and the fields it sets marked. The second call, with no device
    // and no mode, applies what the first one wrote to the registry.
    let results = unsafe {
        [
            ChangeDisplaySettingsExW(
                PCWSTR(name.as_ptr()),
                Some(&mode),
                None,
                CDS_UPDATEREGISTRY | CDS_NORESET,
                None,
            ),
            ChangeDisplaySettingsExW(PCWSTR::null(), None, None, CDS_TYPE(0), None),
        ]
    };
    let done = results.iter().all(|&r| r == DISP_CHANGE_SUCCESSFUL);
    if !done {
        tracing::warn!(
            device,
            width,
            height,
            ?results,
            "Windows did not move the virtual monitor"
        );
    }
    done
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
    fn a_new_monitor_goes_right_of_the_others() {
        let at = |x, width| Monitor {
            handle: 0,
            x,
            y: 0,
            width,
            height: 1080,
            primary: x == 0,
            device: String::new(),
            adapter: String::new(),
        };
        assert_eq!(right_edge(&[at(0, 1920), at(-2560, 2560)]), 1920);
        assert_eq!(right_edge(&[at(1920, 1280), at(0, 1920)]), 3200);
        assert_eq!(right_edge(&[]), 0);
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
