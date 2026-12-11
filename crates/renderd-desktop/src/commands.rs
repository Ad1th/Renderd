//! Everything the window can ask the app to do.

// Tauri hands commands their state by value; they cannot take a reference.
#![allow(clippy::needless_pass_by_value)]
// Some commands are trivial off macOS, but a command can never be const.
#![allow(clippy::missing_const_for_fn)]

use std::path::PathBuf;

use serde::Serialize;
use tauri::{Manager, State};

use renderd_desktop::{
    found, launch, sidecar, supervisor, FoundHost, LogLine, Role, Settings, Status,
};

use crate::platform::{self, ScreenAccess};
use crate::state::AppState;
use crate::updater::{self, UpdateStatus};

/// Facts about this build that the window needs once, at start.
#[derive(Debug, Clone, Serialize)]
pub struct AppInfo {
    /// Version of the app.
    version: &'static str,
    /// `macos`, `windows` or `linux`.
    platform: &'static str,
    /// Roles this computer can play.
    roles: Vec<Role>,
}

/// Describes this build.
#[tauri::command]
pub fn app_info() -> AppInfo {
    AppInfo {
        version: env!("CARGO_PKG_VERSION"),
        platform: platform::name(),
        roles: [Role::Host, Role::Viewer]
            .into_iter()
            .filter(|role| role.supported_here())
            .collect(),
    }
}

/// Returns the saved settings.
#[tauri::command]
pub fn get_settings(state: State<'_, AppState>) -> Settings {
    state.settings()
}

/// Saves new settings and returns them as stored.
///
/// # Errors
/// Refuses to change role while a session is running.
#[tauri::command]
pub fn save_settings(state: State<'_, AppState>, settings: Settings) -> Result<Settings, String> {
    let settings = settings.sanitized();
    if !state.supervisor.set_role(settings.role) {
        return Err("Stop the current session before switching.".to_string());
    }
    Ok(state.replace_settings(settings))
}

/// Returns the current session status.
#[tauri::command]
pub fn get_status(state: State<'_, AppState>) -> Status {
    state.supervisor.status()
}

/// Returns the recent log lines, oldest first.
#[tauri::command]
pub fn get_logs(state: State<'_, AppState>) -> Vec<LogLine> {
    state.supervisor.logs()
}

/// Starts sharing or viewing, depending on the saved role.
///
/// Shared by the window's start button and the `--start` flag.
///
/// # Errors
/// Returns a sentence for the window when the typed address or PIN is not
/// usable.
pub fn start_session(
    state: &AppState,
    host: Option<&str>,
    pin: Option<&str>,
) -> Result<Status, String> {
    let mut settings = state.settings();
    let launch = launch::plan(&settings, host, pin)?;

    if let Some(addr) = launch.host.as_deref() {
        settings.viewer.remember_host(addr);
        state.replace_settings(settings);
    }

    // A packaged app ships the binary beside itself. Failing that, a bare
    // name lets the system find one installed on the PATH.
    let program = sidecar::locate_installed(launch.role)
        .unwrap_or_else(|| PathBuf::from(sidecar::file_name(launch.role)));
    Ok(state
        .supervisor
        .start_with_env(&program, &launch.args, &launch.env))
}

/// Starts sharing or viewing, depending on the saved role.
///
/// `host` is the address typed in the window when viewing. Leave it out to
/// let the viewer find a host on the network. `pin` is the pairing PIN shown
/// on the Mac, for a host that allows control and has not met this viewer.
///
/// # Errors
/// Returns a sentence for the window when the typed address or PIN is not
/// usable.
#[tauri::command]
pub fn start(
    state: State<'_, AppState>,
    host: Option<String>,
    pin: Option<String>,
) -> Result<Status, String> {
    start_session(&state, host.as_deref(), pin.as_deref())
}

/// Passes a viewer's reply code to the running host, which then opens the
/// way to that viewer through both NATs.
///
/// # Errors
/// Returns a sentence for the window when the text is not a reply code or
/// no host is running.
#[tauri::command]
pub fn send_reply(state: State<'_, AppState>, code: String) -> Result<(), String> {
    let code = code.trim();
    if !renderd_desktop::address::is_connection_code(code) {
        return Err(
            "Paste the reply code the other computer shows. It starts with RD.".to_string(),
        );
    }
    // One line only: the host reads a line per code.
    let code: String = code.chars().filter(|c| !c.is_control()).collect();
    state.supervisor.send_line(&format!("reply {code}"))
}

/// Stops the running session.
#[tauri::command]
pub fn stop(state: State<'_, AppState>) {
    state.supervisor.stop();
}

/// Reports whether the screen may be recorded, without prompting.
#[tauri::command]
pub fn screen_access() -> ScreenAccess {
    platform::screen_access()
}

/// Reports whether the host may move the mouse and type, without prompting.
#[tauri::command]
pub fn accessibility_access() -> ScreenAccess {
    platform::accessibility_access()
}

/// Shows the macOS screen recording prompt if it has not been shown yet.
#[tauri::command]
pub fn request_screen_access() -> ScreenAccess {
    platform::request_screen_access()
}

/// Opens the Screen Recording page of System Settings.
///
/// # Errors
/// Returns a sentence for the window if the page could not be opened.
#[tauri::command]
pub fn open_screen_settings() -> Result<(), String> {
    platform::open_screen_settings()
}

/// Opens the Accessibility page of System Settings.
///
/// The host needs Accessibility to move the mouse and type for the PC.
///
/// # Errors
/// Returns a sentence for the window if the page could not be opened.
#[tauri::command]
pub fn open_accessibility_settings() -> Result<(), String> {
    platform::open_accessibility_settings()
}

/// Asks GitHub whether a newer release exists.
#[tauri::command]
pub async fn check_update() -> UpdateStatus {
    tauri::async_runtime::spawn_blocking(updater::check)
        .await
        .unwrap_or_else(|error| UpdateStatus::Unavailable {
            reason: error.to_string(),
        })
}

/// Downloads, checks and installs the newest release, then quits so the new
/// version can take this one's place.
///
/// # Errors
/// Returns a sentence for the window. The running app is left as it was.
#[tauri::command]
pub async fn install_update(app: tauri::AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(updater::install)
        .await
        .map_err(|error| error.to_string())??;
    app.state::<AppState>().supervisor.shutdown();
    app.exit(0);
    Ok(())
}

/// Opens a release page on GitHub in the browser.
///
/// # Errors
/// Returns a sentence for the window if the page could not be opened.
#[tauri::command]
pub fn open_release(url: String) -> Result<(), String> {
    updater::open_page(&url)
}

/// Runs `renderd-viewer --list-hosts` and reads what it found.
fn list_hosts() -> Vec<FoundHost> {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    let program = sidecar::locate_installed(Role::Viewer)
        .unwrap_or_else(|| PathBuf::from(sidecar::file_name(Role::Viewer)));
    let mut command = Command::new(program);
    command
        .args(found::list_args())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    supervisor::hide_console(&mut command);
    let Ok(mut child) = command.spawn() else {
        return Vec::new();
    };
    // The viewer stops by itself; this only guards against one that hangs.
    let deadline = Instant::now() + Duration::from_secs(found::LIST_SECONDS + 8);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(100)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Vec::new();
            }
        }
    }
    let mut stdout = String::new();
    if let Some(mut pipe) = child.stdout.take() {
        use std::io::Read;
        let _ = pipe.read_to_string(&mut stdout);
    }
    found::parse(&stdout)
}

/// Lists the computers sharing their screen on this network.
#[tauri::command]
pub async fn find_hosts() -> Vec<FoundHost> {
    tauri::async_runtime::spawn_blocking(list_hosts)
        .await
        .unwrap_or_default()
}
