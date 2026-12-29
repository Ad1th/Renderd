//! The macOS menu bar item: what the session is doing, and which display it
//! shares.

use std::sync::{Mutex, PoisonError};

use renderd_desktop::{Phase, Role, Status};
use tauri::menu::{CheckMenuItem, IsMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Manager, Wry};

use crate::state::AppState;

const TRAY: &str = "renderd";
const OPEN: &str = "open";
const QUIT: &str = "quit";
/// Menu IDs of displays are this and the display's ID.
const DISPLAY: &str = "display ";

/// The session the menu was last built for, without its live numbers.
struct Shown(Mutex<Option<Status>>);

/// One line on what the session is doing.
fn headline(status: &Status) -> String {
    let peer = status.peer.as_deref().unwrap_or("the other computer");
    match (status.phase, status.role) {
        (Phase::Stopped | Phase::Failed, _) => "Not running".to_string(),
        (Phase::Starting, _) => "Starting".to_string(),
        (Phase::Stopping, _) => "Stopping".to_string(),
        (Phase::Waiting, _) => "Waiting for the other computer".to_string(),
        (Phase::Connecting, _) => "Connecting".to_string(),
        (Phase::Reconnecting, _) => "Reconnecting".to_string(),
        (Phase::Streaming, Role::Host) => format!("Sharing to {peer}"),
        (Phase::Streaming, Role::Viewer) => format!("Showing {peer}"),
    }
}

fn build(app: &AppHandle, status: &Status) -> tauri::Result<Menu<Wry>> {
    let label = |text: &str| MenuItem::new(app, text, false, None::<&str>);
    let menu = Menu::with_items(app, &[&label(&headline(status))?])?;
    if !status.displays.is_empty() {
        menu.append_items(&[
            &PredefinedMenuItem::separator(app)?,
            &label("Display to share")?,
        ])?;
        for display in &status.displays {
            let text = format!("{} ({} × {})", display.name, display.width, display.height);
            let id = format!("{DISPLAY}{}", display.id);
            let item = CheckMenuItem::with_id(app, id, text, true, display.current, None::<&str>)?;
            menu.append(&item)?;
        }
    }
    let rest: [&dyn IsMenuItem<Wry>; 3] = [
        &PredefinedMenuItem::separator(app)?,
        &MenuItem::with_id(app, OPEN, "Open Renderd", true, None::<&str>)?,
        &MenuItem::with_id(app, QUIT, "Quit Renderd", true, None::<&str>)?,
    ];
    menu.append_items(&rest)?;
    Ok(menu)
}

fn on_click(app: &AppHandle, id: &str) {
    match id {
        OPEN => {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.show();
                let _ = window.set_focus();
            }
        }
        QUIT => app.exit(0),
        // The ID is also the line the host takes.
        _ if id.starts_with(DISPLAY) => {
            let supervisor = &app.state::<AppState>().supervisor;
            if let Err(error) = supervisor.send_line(id) {
                eprintln!("could not switch the display: {error}");
            }
            // macOS moved the tick already. Put it back where the host is;
            // the host's next list moves it.
            show(app, &supervisor.status());
        }
        _ => {}
    }
}

fn show(app: &AppHandle, status: &Status) {
    let result = build(app, status).and_then(|menu| {
        app.tray_by_id(TRAY)
            .map_or(Ok(()), |tray| tray.set_menu(Some(menu)))
    });
    if let Err(error) = result {
        eprintln!("could not update the menu bar item: {error}");
    }
}

/// Puts the item in the menu bar.
pub fn setup(app: &AppHandle, status: &Status) -> tauri::Result<()> {
    app.manage(Shown(Mutex::new(None)));
    TrayIconBuilder::with_id(TRAY)
        .icon(tauri::include_image!("icons/menubar.png"))
        .icon_as_template(true)
        .tooltip("Renderd")
        .menu(&build(app, status)?)
        .on_menu_event(|app, event| on_click(app, event.id().as_ref()))
        .build(app)?;
    Ok(())
}

/// Rebuilds the menu when something it shows has changed.
pub fn update(app: &AppHandle, status: &Status) {
    let Some(shown) = app.try_state::<Shown>() else {
        return;
    };
    // The live numbers change several times a second and are not in the menu.
    let mut status = status.clone();
    status.metrics = renderd_desktop::Metrics::default();
    {
        let mut shown = shown.0.lock().unwrap_or_else(PoisonError::into_inner);
        if shown.as_ref() == Some(&status) {
            return;
        }
        *shown = Some(status.clone());
    }
    // Not waited for: this runs on the threads that read the host's output.
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || show(&handle, &status));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_headline_names_the_other_computer_while_streaming() {
        let mut status = Status::new(Role::Host);
        assert_eq!(headline(&status), "Not running");
        status.phase = Phase::Streaming;
        status.peer = Some("192.168.1.34".to_string());
        assert_eq!(headline(&status), "Sharing to 192.168.1.34");
        status.role = Role::Viewer;
        assert_eq!(headline(&status), "Showing 192.168.1.34");
    }
}
