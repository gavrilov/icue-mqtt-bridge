//! icue-mqtt-bridge: tray application and command line in one exe.
//!
//! The exe is built for the Windows GUI subsystem so that no console window
//! appears when it starts at logon. CLI commands attach to the console of
//! the shell that started them (see `icue-cli`).

#![windows_subsystem = "windows"]

mod commands;
mod tray;

use std::path::PathBuf;

use icue_cli::{BuildInfo, Outcome};
use icue_core::config::{state_path, Config};
use icue_core::platform::{listen_for_signals, signal_running_instance, Signal, SingleInstance};
use icue_core::{logging, Bridge, BridgeOptions};
use tauri::{Emitter, Manager, RunEvent};

/// Version, commit and dates embedded by `build.rs`.
pub const BUILD: BuildInfo = BuildInfo {
    version: env!("CARGO_PKG_VERSION"),
    commit: env!("ICUE_GIT_COMMIT"),
    commit_date: env!("ICUE_GIT_COMMIT_DATE"),
    build_date: env!("ICUE_BUILD_DATE"),
};

/// Shared with the Tauri commands and the tray.
pub struct AppState {
    pub bridge: Bridge,
    pub config_path: PathBuf,
}

const WINDOW_LABEL: &str = "main";

/// Shows and focuses the window, creating it when it is not open.
///
/// The window only exists while it is open: closing it destroys the webview,
/// so the WebView2 processes (well over 100 MB) go away and the bridge keeps
/// running in the tray with a few megabytes.
pub fn show_window(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window(WINDOW_LABEL) {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
        return;
    }
    // On Windows a window must not be created from inside an event handler
    // of the main thread (tray click, menu): that deadlocks. Use a thread.
    let app = app.clone();
    std::thread::spawn(move || {
        let built = tauri::WebviewWindowBuilder::new(
            &app,
            WINDOW_LABEL,
            tauri::WebviewUrl::App("index.html".into()),
        )
        .title("icue-mqtt-bridge")
        .inner_size(500.0, 720.0)
        .min_inner_size(420.0, 480.0)
        .center()
        .build();
        match built {
            Ok(window) => {
                let _ = window.set_focus();
            }
            // Two requests at once: the other one created it.
            Err(err) => match app.get_webview_window(WINDOW_LABEL) {
                Some(window) => {
                    let _ = window.set_focus();
                }
                None => tracing::error!("could not open the window: {err}"),
            },
        }
    });
}

fn load_config(path: &std::path::Path) -> (Config, Option<String>) {
    match Config::load(path) {
        Ok(config) => (config, None),
        Err(err) => {
            // Keep the broken file for the user and start with defaults.
            let backup = path.with_extension("toml.invalid");
            let _ = std::fs::copy(path, &backup);
            tracing::error!(
                "{err}; starting with defaults (copy kept at {})",
                backup.display()
            );
            (
                Config::default(),
                Some(format!(
                    "{err}. Started with default settings; the old file was kept as {}.",
                    backup.display()
                )),
            )
        }
    }
}

fn run_tray(config_path: PathBuf, minimized: bool) {
    let Some(_instance) = SingleInstance::acquire() else {
        // Already running: ask that instance to open its window.
        signal_running_instance(Signal::Show);
        return;
    };
    let _log = logging::init(&logging::log_dir(), false);
    tracing::info!(
        "icue-mqtt-bridge {} starting (built {})",
        BUILD.long_version(),
        BUILD.build_date
    );
    let (config, config_error) = load_config(&config_path);

    let app = tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            commands::get_snapshot,
            commands::set_mqtt_control,
            commands::use_icue_profile,
            commands::light_command,
            commands::set_effect_speed,
            commands::set_device_included,
            commands::set_device_split,
            commands::set_light_name,
            commands::get_settings,
            commands::save_settings,
            commands::test_connection,
            commands::get_about,
            commands::open_repository,
            commands::open_log_folder,
        ])
        .setup(move |app| {
            let handle = app.handle().clone();
            tray::build(&handle)?;

            let snapshot_handle = handle.clone();
            let bridge = Bridge::start(BridgeOptions {
                config,
                config_path: Some(config_path.clone()),
                state_path: Some(state_path()),
                sw_version: BUILD.version.to_string(),
                on_snapshot: Box::new(move |snapshot| {
                    let _ = snapshot_handle.emit("snapshot", snapshot);
                    let tray_handle = snapshot_handle.clone();
                    let snapshot = snapshot.clone();
                    let _ = snapshot_handle
                        .run_on_main_thread(move || tray::update(&tray_handle, &snapshot));
                }),
            });
            if let Some(error) = config_error {
                tracing::warn!("{error}");
            }
            tray::update(&handle, &bridge.snapshot());
            app.manage(AppState {
                bridge,
                config_path: config_path.clone(),
            });

            let signal_handle = handle.clone();
            listen_for_signals(move |signal| {
                let app = signal_handle.clone();
                let _ = signal_handle.run_on_main_thread(move || match signal {
                    Signal::Show => show_window(&app),
                    Signal::Quit => app.exit(0),
                });
            });

            if !minimized {
                show_window(&handle);
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("failed to start the application");

    app.run(|handle, event| match event {
        RunEvent::ExitRequested { api, code, .. } => {
            // Closing the window destroys it; the bridge stays in the tray.
            if code.is_none() {
                api.prevent_exit();
            }
        }
        RunEvent::Exit => {
            // Always hand the lighting back to iCUE before the process ends.
            if let Some(state) = handle.try_state::<AppState>() {
                state.bridge.shutdown();
            }
            tracing::info!("icue-mqtt-bridge exited");
        }
        _ => {}
    });
}

fn main() {
    match icue_cli::dispatch(BUILD) {
        Outcome::Exit(code) => std::process::exit(code),
        Outcome::RunTray {
            config_path,
            minimized,
        } => run_tray(config_path, minimized),
    }
}
