//! Extend mode on Windows, through the free, MIT-licensed Virtual Display
//! Driver (<https://github.com/VirtualDrivers/Virtual-Display-Driver>).
//!
//! Windows cannot add a display from an app by itself; it takes an indirect
//! display driver. Renderd does not ship one (a driver has to be signed by
//! Microsoft, which costs money). The Virtual Display Driver is signed and
//! free, and when it is installed Renderd drives it through the named pipe
//! the driver listens on: it asks for one more monitor when a viewer
//! connects, sizes it to the viewer, captures it, and puts the monitor
//! count back when the session ends.

/// Where the driver listens for commands.
#[cfg(target_os = "windows")]
const PIPE: &str = r"\\.\pipe\MTTVirtualDisplayPipe";

/// The driver's settings file, which holds the monitor count.
#[cfg(target_os = "windows")]
const SETTINGS: &str = r"C:\VirtualDisplayDriver\vdd_settings.xml";

/// Where to get the driver, for messages.
#[cfg(target_os = "windows")]
pub const DRIVER_URL: &str = "https://github.com/VirtualDrivers/Virtual-Display-Driver/releases";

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

/// A virtual monitor added for one session. Dropping it removes the monitor
/// again, unless it was there before the session.
#[cfg(target_os = "windows")]
#[derive(Debug)]
pub struct VirtualDisplay {
    id: u32,
    /// The monitor count to put back when the session ends, or `None` when
    /// the virtual monitor was already there.
    restore_count: Option<u32>,
}

#[cfg(target_os = "windows")]
impl VirtualDisplay {
    /// Adds a virtual monitor of about `width` x `height`, or takes one the
    /// driver already shows.
    ///
    /// # Errors
    /// A sentence for the log when the driver is not installed or the
    /// monitor does not appear.
    pub fn create(width: u32, height: u32) -> Result<Self, String> {
        use crate::win_display;

        if let Some(id) = win_display::virtual_display_id() {
            Self::fit(id, width, height);
            return Ok(Self {
                id,
                restore_count: None,
            });
        }

        let count = std::fs::read_to_string(SETTINGS)
            .ok()
            .and_then(|xml| parse_count(&xml))
            .unwrap_or(0);
        send(&format!("SETDISPLAYCOUNT {}", count + 1))?;

        let deadline = std::time::Instant::now() + APPEAR_TIMEOUT;
        let id = loop {
            if let Some(id) = win_display::virtual_display_id() {
                break id;
            }
            if std::time::Instant::now() >= deadline {
                let _ = send(&format!("SETDISPLAYCOUNT {count}"));
                return Err("the Virtual Display Driver did not add a monitor".to_string());
            }
            std::thread::sleep(std::time::Duration::from_millis(250));
        };
        Self::fit(id, width, height);
        tracing::info!(display_id = id, "Added a virtual monitor for the viewer");
        Ok(Self {
            id,
            restore_count: Some(count),
        })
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
    fn drop(&mut self) {
        if let Some(count) = self.restore_count {
            if let Err(e) = send(&format!("SETDISPLAYCOUNT {count}")) {
                tracing::warn!("Could not remove the virtual monitor: {e}");
            }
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
}
