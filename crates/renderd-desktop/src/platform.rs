//! The few things that differ between macOS, Windows and Linux.

use serde::Serialize;

/// Whether this computer may record its screen.
// Each platform only ever builds some of these.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ScreenAccess {
    /// Recording is allowed.
    Granted,
    /// macOS has not allowed it yet.
    Denied,
    /// This platform does not gate screen recording up front, or does not
    /// share at all. On Linux the desktop portal asks when sharing starts, so
    /// there is nothing to check beforehand.
    Unneeded,
}

/// Checks screen recording access without prompting.
#[cfg(target_os = "macos")]
pub fn screen_access() -> ScreenAccess {
    if renderd_sc_sys::permission::ScreenRecordingPermission::check().is_granted() {
        ScreenAccess::Granted
    } else {
        ScreenAccess::Denied
    }
}

/// Checks screen recording access without prompting.
#[cfg(not(target_os = "macos"))]
pub const fn screen_access() -> ScreenAccess {
    ScreenAccess::Unneeded
}

/// Checks, without prompting, whether the host may move the mouse and type.
/// Only macOS gates this up front.
#[cfg(target_os = "macos")]
pub fn accessibility_access() -> ScreenAccess {
    if renderd_sc_sys::permission::AccessibilityPermission::check().is_granted() {
        ScreenAccess::Granted
    } else {
        ScreenAccess::Denied
    }
}

/// Checks, without prompting, whether the host may move the mouse and type.
/// Only macOS gates this up front.
#[cfg(not(target_os = "macos"))]
pub const fn accessibility_access() -> ScreenAccess {
    ScreenAccess::Unneeded
}

/// Asks macOS to show its screen recording prompt.
///
/// macOS only shows the prompt once per app. After that this just reports the
/// current answer, and the user has to change it in System Settings.
#[cfg(target_os = "macos")]
pub fn request_screen_access() -> ScreenAccess {
    if renderd_sc_sys::permission::ScreenRecordingPermission::request() {
        ScreenAccess::Granted
    } else {
        ScreenAccess::Denied
    }
}

/// Asks for screen recording access. Nothing to ask for on this platform.
#[cfg(not(target_os = "macos"))]
pub const fn request_screen_access() -> ScreenAccess {
    ScreenAccess::Unneeded
}

/// Screen Recording page of System Settings.
const SCREEN_PANE: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture";

/// Accessibility page of System Settings. The host needs this permission to
/// move the mouse and type when control from the PC is allowed.
const ACCESSIBILITY_PANE: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility";

/// Opens a page of System Settings.
#[cfg(target_os = "macos")]
fn open_settings_pane(pane: &str) -> Result<(), String> {
    std::process::Command::new("/usr/bin/open")
        .arg(pane)
        .status()
        .map_err(|error| format!("Could not open System Settings: {error}"))
        .and_then(|status| {
            if status.success() {
                Ok(())
            } else {
                Err("Could not open System Settings.".to_string())
            }
        })
}

/// There is no System Settings off macOS.
#[cfg(not(target_os = "macos"))]
#[allow(clippy::unnecessary_wraps)]
const fn open_settings_pane(_pane: &str) -> Result<(), String> {
    Ok(())
}

/// Opens the Screen Recording page of System Settings.
///
/// Does nothing off macOS.
///
/// # Errors
/// Returns a sentence for the window if the page could not be opened.
// Trivial off macOS, but `open` there can never be const.
#[allow(clippy::missing_const_for_fn)]
pub fn open_screen_settings() -> Result<(), String> {
    open_settings_pane(SCREEN_PANE)
}

/// Opens the Accessibility page of System Settings.
///
/// Does nothing off macOS.
///
/// # Errors
/// Returns a sentence for the window if the page could not be opened.
// Trivial off macOS, but `open` there can never be const.
#[allow(clippy::missing_const_for_fn)]
pub fn open_accessibility_settings() -> Result<(), String> {
    open_settings_pane(ACCESSIBILITY_PANE)
}

/// Short name of the operating system, for the window to adapt its wording.
pub const fn name() -> &'static str {
    if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "windows") {
        "windows"
    } else {
        "linux"
    }
}
