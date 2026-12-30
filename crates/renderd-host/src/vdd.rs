//! Extend mode on Windows, through the free, MIT-licensed Virtual Display
//! Driver (<https://github.com/VirtualDrivers/Virtual-Display-Driver>).
//!
//! Windows cannot add a display from an app by itself; it takes an indirect
//! display driver. Renderd does not ship one (a driver has to be signed by
//! Microsoft, which costs money). The Virtual Display Driver is signed and
//! free, and when it is installed Renderd drives it through the named pipe
//! the driver listens on.
//!
//! The driver always keeps one monitor, whatever count it is asked for. It is
//! on the desktop only while a viewer watches it: a session puts it there,
//! sizes it to the viewer and captures it, and the end of the session takes
//! it off again. Otherwise windows and the mouse could end up on a screen
//! that nobody sees.

#[cfg(target_os = "windows")]
use std::sync::{Mutex, PoisonError};

/// Where the driver listens for commands.
#[cfg(target_os = "windows")]
const PIPE: &str = r"\\.\pipe\MTTVirtualDisplayPipe";

/// The driver's settings file, which holds the monitor count.
#[cfg(target_os = "windows")]
const SETTINGS: &str = r"C:\VirtualDisplayDriver\vdd_settings.xml";

/// Where to get the driver, for messages.
#[cfg(target_os = "windows")]
pub const DRIVER_URL: &str = "https://github.com/VirtualDrivers/Virtual-Display-Driver/releases";

/// The file that remembers where the monitor was, beside the host's id.
#[cfg(target_os = "windows")]
const PLACE_FILE: &str = "virtual-monitor-place";

/// How long the new monitor may take to appear after the driver restarts.
#[cfg(target_os = "windows")]
const APPEAR_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// A command for the driver, as the UTF-16 bytes it reads from the pipe.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn command_bytes(command: &str) -> Vec<u8> {
    command.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

/// The monitor count in the driver's settings file.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn parse_count(xml: &str) -> Option<u32> {
    let start = xml.find("<count>")? + "<count>".len();
    let end = start + xml[start..].find("</count>")?;
    xml[start..end].trim().parse().ok()
}

/// What the sessions share. A viewer that reconnects can start a session
/// before the old one has let go of the monitor.
#[cfg(target_os = "windows")]
#[derive(Debug)]
struct Shared {
    /// How many sessions use the virtual monitor.
    sessions: u32,
    /// The monitor count to put back after the last one, or `None` when the
    /// driver already had a monitor.
    restore_count: Option<u32>,
}

#[cfg(target_os = "windows")]
static SHARED: Mutex<Shared> = Mutex::new(Shared {
    sessions: 0,
    restore_count: None,
});

#[cfg(target_os = "windows")]
impl Shared {
    /// Takes the monitor off the desktop and remembers where it was.
    fn put_away(&mut self) {
        self.sessions = 0;
        if let Some((x, y)) = crate::win_display::hide_virtual() {
            if let Some(dir) = renderd_config::identity::state_dir() {
                if let Err(e) = std::fs::write(dir.join(PLACE_FILE), format!("{x} {y}\n")) {
                    tracing::warn!("Could not save where the virtual monitor was: {e}");
                }
            }
        }
        if let Some(count) = self.restore_count.take() {
            if let Err(e) = send(&format!("SETDISPLAYCOUNT {count}")) {
                tracing::warn!("Could not remove the virtual monitor: {e}");
            }
        }
    }
}

/// Takes the virtual monitor off the desktop when the host starts or stops.
///
/// Windows keeps showing it after a host is gone. One that was killed leaves
/// it there, and so does the driver right after it is installed.
#[cfg(target_os = "windows")]
pub fn put_away() {
    SHARED
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .put_away();
}

/// The place in [`PLACE_FILE`], as x and y.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn parse_place(text: &str) -> Option<(i32, i32)> {
    let mut numbers = text.split_whitespace().map(str::parse);
    match (numbers.next(), numbers.next()) {
        (Some(Ok(x)), Some(Ok(y))) => Some((x, y)),
        _ => None,
    }
}

/// The virtual monitor of one session. Dropping the last one takes the
/// monitor off the desktop.
#[cfg(target_os = "windows")]
#[derive(Debug)]
pub struct VirtualDisplay {
    id: u32,
}

#[cfg(target_os = "windows")]
impl VirtualDisplay {
    /// Shows the driver's virtual monitor at about `width` x `height`, or adds
    /// one if it has none.
    ///
    /// # Errors
    /// A sentence for the log when the driver is not installed or the
    /// monitor does not appear.
    pub fn create(width: u32, height: u32) -> Result<Self, String> {
        use crate::win_display;

        let mut shared = SHARED.lock().unwrap_or_else(PoisonError::into_inner);
        let last = renderd_config::identity::state_dir()
            .and_then(|dir| std::fs::read_to_string(dir.join(PLACE_FILE)).ok())
            .and_then(|text| parse_place(&text));
        let shown = || win_display::show_virtual(width, height, last);
        let id = if let Some(id) = shown() {
            id
        } else {
            let count = std::fs::read_to_string(SETTINGS)
                .ok()
                .and_then(|xml| parse_count(&xml))
                .unwrap_or(0);
            send(&format!("SETDISPLAYCOUNT {}", count + 1))?;

            let deadline = std::time::Instant::now() + APPEAR_TIMEOUT;
            let id = loop {
                if let Some(id) = shown() {
                    break id;
                }
                if std::time::Instant::now() >= deadline {
                    let _ = send(&format!("SETDISPLAYCOUNT {count}"));
                    return Err("the Virtual Display Driver did not add a monitor".to_string());
                }
                std::thread::sleep(std::time::Duration::from_millis(250));
            };
            tracing::info!(display_id = id, "Added a virtual monitor for the viewer");
            shared.restore_count = Some(count);
            id
        };
        shared.sessions += 1;
        drop(shared);
        Self::fit(id, width, height);
        Ok(Self { id })
    }

    /// Sizes monitor `id` to the viewer, as near as the driver's modes allow.
    fn fit(id: u32, width: u32, height: u32) {
        let Some(monitor) = crate::win_display::by_id(id) else {
            return;
        };
        if let Some((w, h)) = crate::win_display::set_size(&monitor, width, height) {
            tracing::info!(width = w, height = h, "Virtual monitor size set");
        } else {
            tracing::warn!(
                width,
                height,
                "The virtual monitor has no mode that fits the viewer; add one in vdd_settings.xml"
            );
        }
    }

    /// The display id of the virtual monitor (see `win_display`).
    #[must_use]
    pub const fn display_id(&self) -> u32 {
        self.id
    }
}

#[cfg(target_os = "windows")]
impl Drop for VirtualDisplay {
    // Held to the end: no session may start while the monitor goes away.
    #[allow(clippy::significant_drop_tightening)]
    fn drop(&mut self) {
        let mut shared = SHARED.lock().unwrap_or_else(PoisonError::into_inner);
        shared.sessions = shared.sessions.saturating_sub(1);
        if shared.sessions == 0 {
            shared.put_away();
        }
    }
}

/// Sends one command to the driver.
#[cfg(target_os = "windows")]
fn send(command: &str) -> Result<(), String> {
    use std::io::Write;

    let mut pipe = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(PIPE)
        .map_err(|e| {
            format!("the Virtual Display Driver is not installed or not running ({e}); get it from {DRIVER_URL}")
        })?;
    pipe.write_all(&command_bytes(command))
        .map_err(|e| format!("could not talk to the Virtual Display Driver: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_are_utf16_little_endian() {
        assert_eq!(command_bytes("PING"), b"P\0I\0N\0G\0");
    }

    #[test]
    fn the_monitor_count_is_read_from_the_settings() {
        let xml = "<vdd_settings>\n<monitors>\n  <count> 2 </count>\n</monitors>";
        assert_eq!(parse_count(xml), Some(2));
        assert_eq!(parse_count("<monitors></monitors>"), None);
        assert_eq!(parse_count("<count>x</count>"), None);
    }

    #[test]
    fn the_place_is_read_back_from_its_file() {
        assert_eq!(parse_place("-1920 40\n"), Some((-1920, 40)));
        assert_eq!(parse_place("1920"), None);
        assert_eq!(parse_place("left 0"), None);
        assert_eq!(parse_place(""), None);
    }
}
