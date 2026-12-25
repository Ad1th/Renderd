//! The displays that are in use right now.

use core_graphics::display::{CGDisplay, CGMainDisplayID};

/// One display.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActiveDisplay {
    /// The `CGDirectDisplayID`.
    pub id: u32,
    /// Size of its desktop, as System Settings shows it.
    pub desktop: (u32, u32),
    /// Size in pixels, twice the desktop on a Retina display.
    pub pixels: (u32, u32),
}

/// The display with the menu bar.
#[must_use]
#[allow(unsafe_code)]
pub fn main_display_id() -> u32 {
    // SAFETY: takes no arguments and only reads window server state.
    unsafe { CGMainDisplayID() }
}

/// Lists the active displays, virtual ones included.
#[must_use]
pub fn active_displays() -> Vec<ActiveDisplay> {
    let size = |width: u64, height: u64| {
        let size = (u32::try_from(width).ok()?, u32::try_from(height).ok()?);
        (size.0 > 0 && size.1 > 0).then_some(size)
    };
    CGDisplay::active_displays()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|id| {
            // Nothing for a display that was unplugged just now.
            let mode = CGDisplay::new(id).display_mode()?;
            Some(ActiveDisplay {
                id,
                desktop: size(mode.width(), mode.height())?,
                pixels: size(mode.pixel_width(), mode.pixel_height())?,
            })
        })
        .collect()
}
