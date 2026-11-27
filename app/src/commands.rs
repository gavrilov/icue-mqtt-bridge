//! Tauri commands: the thin layer between the window and the bridge. All
//! lighting logic stays in `icue-core`.

use std::os::windows::process::CommandExt;
use std::path::Path;
use std::time::Duration;

use icue_core::config::Config;
use icue_core::credentials::{resolve_password, store_password, stored_password};
use icue_core::platform::{autostart_installed, install_autostart, uninstall_autostart};
use icue_core::{logging, Input, Snapshot};
use icue_mqtt::parse_light_command;
use serde::{Deserialize, Serialize};
use tauri::State;

use crate::{AppState, BUILD};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const REPOSITORY: &str = "https://github.com/gavrilov/icue-mqtt-bridge";

/// Opens a file, folder or URL with the Windows shell.
pub fn open_path(path: &Path) {
    let _ = std::process::Command::new("explorer.exe")
        .arg(path)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn();
}

/// The settings form of the MQTT tab.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub tls: bool,
    pub client_id: String,
    pub base_topic: String,
    pub discovery: bool,
    pub discovery_prefix: String,
    pub device_name: String,
    pub restore_on_start: bool,
    pub autostart: bool,
    /// Output only: whether Credential Manager has a password for this login.
    #[serde(default)]
    pub password_stored: bool,
}

impl Settings {
    fn from_config(config: &Config) -> Self {
        Self {
            host: config.mqtt.host.clone(),
            port: config.mqtt.port,
            username: config.mqtt.username.clone(),
            tls: config.mqtt.tls,
            client_id: config.mqtt.client_id.clone(),
            base_topic: config.base_topic(),
            discovery: config.homeassistant.discovery,
            discovery_prefix: config.homeassistant.discovery_prefix.clone(),
            device_name: config.homeassistant.device_name.clone(),
            restore_on_start: config.lighting.restore_on_start,
            autostart: autostart_installed(),
            password_stored: !config.mqtt.username.is_empty()
                && matches!(
                    stored_password(&config.mqtt.username, &config.mqtt.host),
                    Ok(Some(_))
                ),
        }
    }

    /// Applies the form to a copy of the current config.
    fn apply_to(&self, base: &Config) -> Result<Config, String> {
        if self.host.trim().is_empty() {
            return Err("Host is required.".into());
        }
        if self.port == 0 {
            return Err("Port must be between 1 and 65535.".into());
        }
        for (name, value) in [
            ("Client id", &self.client_id),
            ("Base topic", &self.base_topic),
        ] {
            if value.contains(['#', '+']) || value.chars().any(char::is_whitespace) {
                return Err(format!("{name} must not contain spaces, # or +."));
            }
        }
        let mut config = base.clone();
        config.mqtt.host = self.host.clone();
        config.mqtt.port = self.port;
        config.mqtt.username = self.username.clone();
        config.mqtt.tls = self.tls;
        config.mqtt.client_id = self.client_id.clone();
        config.mqtt.base_topic = self.base_topic.clone();
        config.homeassistant.discovery = self.discovery;
        config.homeassistant.discovery_prefix = self.discovery_prefix.clone();
        config.homeassistant.device_name = self.device_name.clone();
        config.lighting.restore_on_start = self.restore_on_start;
        config.normalize();
        // An explicit base topic equal to the default is stored as "default".
        if config.mqtt.base_topic == icue_mqtt::default_base_topic(&config.mqtt.client_id) {
            config.mqtt.base_topic.clear();
        }
        Ok(config)
    }
}

/// The About tab.
#[derive(Debug, Clone, Serialize)]
pub struct About {
    pub version: &'static str,
    pub commit: &'static str,
    pub commit_date: &'static str,
    pub build_date: &'static str,
    pub repository: &'static str,
    pub log_dir: String,
    pub config_path: String,
}

#[tauri::command]
pub fn get_snapshot(state: State<'_, AppState>) -> Snapshot {
    state.bridge.snapshot()
}

#[tauri::command]
pub fn set_mqtt_control(state: State<'_, AppState>, allowed: bool) {
    state.bridge.send(Input::SetMqttControl(allowed));
}

#[tauri::command]
pub fn use_icue_profile(state: State<'_, AppState>) {
    state.bridge.send(Input::UseIcueProfile);
}

/// A light command from the window. It goes through the same parser as an
/// MQTT payload, so the window cannot do anything a controller could not.
#[tauri::command]
pub fn light_command(
    state: State<'_, AppState>,
    light_id: String,
    command: serde_json::Value,
) -> Result<(), String> {
    let command = parse_light_command(command.to_string().as_bytes()).map_err(|e| e.to_string())?;
    state.bridge.send(Input::LightCommand { light_id, command });
    Ok(())
}

#[tauri::command]
pub fn set_effect_speed(state: State<'_, AppState>, speed: u8) {
    state.bridge.send(Input::SetEffectSpeed(speed));
}

#[tauri::command]
pub fn set_device_included(state: State<'_, AppState>, device_id: String, included: bool) {
    state.bridge.send(Input::SetDeviceIncluded {
        device_id,
        included,
    });
}

/// "One light per fan / strip" for a controller.
#[tauri::command]
pub fn set_device_split(state: State<'_, AppState>, device_id: String, split: bool) {
    state
        .bridge
        .send(Input::SetDeviceSplit { device_id, split });
}

/// Renames a light; an empty name restores the default.
#[tauri::command]
pub fn set_light_name(state: State<'_, AppState>, key: String, name: String) {
    state.bridge.send(Input::SetLightName { key, name });
}

#[tauri::command]
pub fn get_settings(state: State<'_, AppState>) -> Settings {
    Settings::from_config(&state.bridge.config())
}

/// Saves the settings. The password (if one was typed) goes to Windows
/// Credential Manager; the config file never contains it. The broker
/// connection is re-established without restarting the app.
#[tauri::command]
pub fn save_settings(
    state: State<'_, AppState>,
    settings: Settings,
    password: Option<String>,
) -> Result<String, String> {
    let config = settings.apply_to(&state.bridge.config())?;
    let mut notes = Vec::new();
    let new_password = password.filter(|p| !p.is_empty());
    if let Some(password) = &new_password {
        if config.mqtt.username.is_empty() {
            return Err("Enter a username to store a password.".into());
        }
        store_password(&config.mqtt.username, &config.mqtt.host, password)
            .map_err(|e| format!("Could not store the password: {e}"))?;
        notes.push("password stored in Windows Credential Manager");
    }
    if settings.autostart != autostart_installed() {
        if settings.autostart {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            install_autostart(&exe).map_err(|e| format!("Could not enable start at logon: {e}"))?;
            notes.push("start at logon enabled");
        } else {
            uninstall_autostart().map_err(|e| format!("Could not disable start at logon: {e}"))?;
            notes.push("start at logon disabled");
        }
    }
    state.bridge.apply_config(config, new_password.is_some());
    tracing::info!("settings saved from the window");
    Ok(if notes.is_empty() {
        "Saved.".to_string()
    } else {
        format!("Saved ({}).", notes.join(", "))
    })
}

/// Tries a broker login with the values in the form (not yet saved). Uses
/// the typed password, or the stored one when the field is empty.
#[tauri::command]
pub async fn test_connection(
    state: State<'_, AppState>,
    settings: Settings,
    password: Option<String>,
) -> Result<String, String> {
    let config = settings.apply_to(&state.bridge.config())?;
    let password = password
        .filter(|p| !p.is_empty())
        .or_else(|| resolve_password(&config.mqtt.username, &config.mqtt.host));
    let mqtt = config.mqtt_settings(password);
    let target = format!("{}:{}", mqtt.host, mqtt.port);
    tauri::async_runtime::spawn_blocking(move || {
        icue_mqtt::test_connection(&mqtt, Duration::from_secs(8))
    })
    .await
    .map_err(|e| e.to_string())?
    .map(|()| format!("Connected to {target}: the broker accepted the login."))
    .map_err(|e| format!("Connection to {target} failed: {e}"))
}

#[tauri::command]
pub fn get_about(state: State<'_, AppState>) -> About {
    About {
        version: BUILD.version,
        commit: BUILD.commit,
        commit_date: BUILD.commit_date,
        build_date: BUILD.build_date,
        repository: REPOSITORY,
        log_dir: logging::log_dir().display().to_string(),
        config_path: state.config_path.display().to_string(),
    }
}

#[tauri::command]
pub fn open_repository() {
    open_path(Path::new(REPOSITORY));
}

#[tauri::command]
pub fn open_log_folder() {
    let dir = logging::log_dir();
    let _ = std::fs::create_dir_all(&dir);
    open_path(&dir);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form() -> Settings {
        Settings {
            host: " 192.168.1.5 ".into(),
            port: 8883,
            username: "bridge".into(),
            tls: true,
            client_id: "pc1".into(),
            base_topic: "icue/pc1".into(),
            discovery: false,
            discovery_prefix: "homeassistant".into(),
            device_name: "Desk PC".into(),
            restore_on_start: true,
            autostart: false,
            password_stored: false,
        }
    }

    #[test]
    fn form_values_end_up_in_the_config() {
        let config = form().apply_to(&Config::default()).unwrap();
        assert_eq!(config.mqtt.host, "192.168.1.5");
        assert_eq!(config.mqtt.port, 8883);
        assert!(config.mqtt.tls);
        assert_eq!(
            config.mqtt.base_topic, "",
            "default base topic is not pinned"
        );
        assert_eq!(config.base_topic(), "icue/pc1");
        assert!(!config.homeassistant.discovery);
        assert_eq!(config.homeassistant.device_name, "Desk PC");
        assert!(config.lighting.restore_on_start);
        // Settings that are not on the form are preserved.
        assert!(config.lighting.allow_mqtt_control);
    }

    #[test]
    fn invalid_forms_are_rejected_with_a_readable_message() {
        let mut bad = form();
        bad.host = "  ".into();
        assert!(bad
            .apply_to(&Config::default())
            .unwrap_err()
            .contains("Host"));
        let mut bad = form();
        bad.base_topic = "icue/#".into();
        assert!(bad
            .apply_to(&Config::default())
            .unwrap_err()
            .contains("Base topic"));
        let mut bad = form();
        bad.port = 0;
        assert!(bad
            .apply_to(&Config::default())
            .unwrap_err()
            .contains("Port"));
    }
}
