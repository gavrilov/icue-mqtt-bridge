//! Tray icon: status line, Open, "Allow MQTT control", "Use iCUE profile",
//! Open log, Quit.

use icue_core::{logging, Input, Snapshot};
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, Wry};

use crate::{commands::open_path, show_window, AppState};

const TRAY_ID: &str = "main";

/// Menu items that change with the bridge state.
pub struct TrayItems {
    status: MenuItem<Wry>,
    allow: CheckMenuItem<Wry>,
    use_icue: MenuItem<Wry>,
}

/// One-line status for the menu and the tooltip.
pub fn status_text(s: &Snapshot) -> String {
    let sdk = if s.sdk_connected {
        "iCUE connected"
    } else {
        "iCUE not connected"
    };
    let mqtt = if s.mqtt_connected {
        "MQTT connected"
    } else {
        "MQTT not connected"
    };
    let source = if s.source == "mqtt" {
        "source MQTT"
    } else {
        "source iCUE"
    };
    format!("{sdk}, {mqtt}, {source}")
}

/// Newest log file, or the log folder when there is none yet.
fn latest_log() -> std::path::PathBuf {
    let dir = logging::log_dir();
    std::fs::read_dir(&dir)
        .ok()
        .and_then(|entries| {
            entries
                .filter_map(Result::ok)
                .filter(|e| e.path().extension().is_some_and(|x| x == "log"))
                .max_by_key(|e| e.metadata().and_then(|m| m.modified()).ok())
                .map(|e| e.path())
        })
        .unwrap_or(dir)
}

pub fn build(app: &AppHandle) -> tauri::Result<()> {
    let status = MenuItem::with_id(app, "status", "Starting...", false, None::<&str>)?;
    let open = MenuItem::with_id(app, "open", "Open", true, None::<&str>)?;
    let allow =
        CheckMenuItem::with_id(app, "allow", "Allow MQTT control", true, true, None::<&str>)?;
    let use_icue = MenuItem::with_id(app, "use_icue", "Use iCUE profile", true, None::<&str>)?;
    let log = MenuItem::with_id(app, "log", "Open log", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
    let menu = Menu::with_items(
        app,
        &[
            &status,
            &PredefinedMenuItem::separator(app)?,
            &open,
            &allow,
            &use_icue,
            &PredefinedMenuItem::separator(app)?,
            &log,
            &quit,
        ],
    )?;

    let mut builder = TrayIconBuilder::with_id(TRAY_ID)
        .tooltip("icue-mqtt-bridge")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "open" => show_window(app),
            "allow" => {
                // The check mark was already toggled by the click.
                let (Some(items), Some(state)) =
                    (app.try_state::<TrayItems>(), app.try_state::<AppState>())
                else {
                    return;
                };
                let allowed = items.allow.is_checked().unwrap_or(true);
                state.bridge.send(Input::SetMqttControl(allowed));
            }
            "use_icue" => {
                if let Some(state) = app.try_state::<AppState>() {
                    state.bridge.send(Input::UseIcueProfile);
                }
            }
            "log" => open_path(&latest_log()),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_window(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder.build(app)?;
    app.manage(TrayItems {
        status,
        allow,
        use_icue,
    });
    Ok(())
}

/// Reflects a new snapshot in the tray. Must run on the main thread.
pub fn update(app: &AppHandle, snapshot: &Snapshot) {
    let Some(items) = app.try_state::<TrayItems>() else {
        return;
    };
    let text = status_text(snapshot);
    let _ = items.status.set_text(&text);
    let _ = items.allow.set_checked(snapshot.mqtt_control);
    let _ = items
        .use_icue
        .set_enabled(snapshot.sdk_connected && snapshot.source == "mqtt");
    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        let _ = tray.set_tooltip(Some(format!("icue-mqtt-bridge\n{text}")));
    }
}
