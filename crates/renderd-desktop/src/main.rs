//! The Renderd desktop app.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;
#[cfg(target_os = "macos")]
mod menubar;
mod platform;
mod state;
mod updater;

use renderd_desktop::{Phase, Role, Settings, Supervisor, Update};
use tauri::{AppHandle, Emitter, Manager, RunEvent};

use crate::state::AppState;

/// Command-line flag that starts a session as soon as the app opens.
const START_FLAG: &str = "--start";

/// Name of the file the settings are kept in, inside the app's config folder.
const SETTINGS_FILE: &str = "settings.json";

/// The window's assets and configuration, embedded at build time.
// The generated code ends a failed asset lookup with `std::process::exit`,
// which the workspace bans in its own code.
#[allow(clippy::disallowed_methods)]
fn context() -> tauri::Context {
    tauri::generate_context!()
}

/// Remembers that this computer has had a working session, so later opens
/// of the app can start by themselves.
fn note_streaming(app: &AppHandle, update: &Update) {
    let Update::Status(status) = update else {
        return;
    };
    if status.phase != Phase::Streaming {
        return;
    }
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    let mut settings = state.settings();
    if !settings.launch.used_before {
        settings.launch.used_before = true;
        state.replace_settings(settings);
    }
}

/// Passes a supervisor update on to the window.
fn forward(app: &AppHandle, update: Update) {
    note_streaming(app, &update);
    #[cfg(target_os = "macos")]
    if let Update::Status(status) = &update {
        menubar::update(app, status);
    }
    // Emitting only fails while the app is shutting down, when nobody listens.
    let _ = match update {
        Update::Status(status) => app.emit("status", status),
        Update::Log(line) => app.emit("log", line),
    };
}

/// Loads the settings and puts the shared state in place.
fn setup(app: &tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let settings_path = app.path().app_config_dir()?.join(SETTINGS_FILE);
    let settings = Settings::load(&settings_path);

    let handle = app.handle().clone();
    let supervisor = Supervisor::new(settings.role, move |update| forward(&handle, update));
    app.manage(AppState::new(supervisor, settings, settings_path));

    #[cfg(target_os = "macos")]
    menubar::setup(app.handle(), &app.state::<AppState>().supervisor.status())?;

    // `renderd --start` goes straight to sharing (or viewing), for login
    // items and shortcuts. A failure shows in the window like any other.
    let state = app.state::<AppState>();
    if std::env::args().any(|arg| arg == START_FLAG) {
        let _ = commands::start_session(&state, None, None);
    } else if state.settings().launch.starts_on_open() {
        // After the first working session, opening the app is enough: the
        // host shares again, and the viewer goes back to the last host (or
        // finds one on the network).
        let settings = state.settings();
        let host = match settings.role {
            Role::Viewer => settings.viewer.recent_hosts.first().cloned(),
            Role::Host => None,
        };
        let _ = commands::start_session(&state, host.as_deref(), None);
    }
    Ok(())
}

fn main() {
    let app = tauri::Builder::default()
        .setup(|app| setup(app))
        .invoke_handler(tauri::generate_handler![
            commands::app_info,
            commands::get_settings,
            commands::save_settings,
            commands::get_status,
            commands::get_logs,
            commands::start,
            commands::stop,
            commands::send_reply,
            commands::screen_access,
            commands::request_screen_access,
            commands::open_screen_settings,
            commands::open_accessibility_settings,
            commands::check_update,
            commands::install_update,
            commands::open_release,
            commands::find_hosts,
            commands::accessibility_access,
        ])
        .build(context())
        .expect("the Renderd window could not be created");

    app.run(|app, event| {
        // Quitting must not leave a host or viewer running with no window.
        if matches!(event, RunEvent::Exit) {
            app.state::<AppState>().supervisor.shutdown();
        }
    });
}
