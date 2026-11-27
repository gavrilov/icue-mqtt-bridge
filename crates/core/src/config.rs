//! The config file (`%APPDATA%\icue-mqtt-bridge\config.toml`).
//!
//! It holds only non-secret settings. The broker password lives in Windows
//! Credential Manager (see [`crate::credentials`]).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use icue_ha::{DiscoveryConfig, DEFAULT_BIRTH_TOPIC, DEFAULT_DISCOVERY_PREFIX};
use icue_mqtt::{default_base_topic, MqttSettings, Topics};
use serde::{Deserialize, Serialize};

use crate::engine::EngineConfig;

/// Folder name below `%APPDATA%` and `%LOCALAPPDATA%`.
pub const APP_DIR: &str = "icue-mqtt-bridge";
/// Default MQTT client id.
pub const DEFAULT_CLIENT_ID: &str = "icue-mqtt-bridge";

/// Errors while reading or writing the config file.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("cannot read {path}: {source}")]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("cannot write {path}: {source}")]
    Write {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{path} is not valid: {message}")]
    Parse { path: PathBuf, message: String },
}

/// `[mqtt]` section.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MqttConfig {
    /// Broker host name or IP. Empty = not configured yet.
    pub host: String,
    pub port: u16,
    /// Broker user; empty = anonymous.
    pub username: String,
    /// Use TLS (rustls, Windows certificate store as trust roots).
    pub tls: bool,
    pub client_id: String,
    /// Base topic; empty = `icue/<client_id>`.
    pub base_topic: String,
}

impl Default for MqttConfig {
    fn default() -> Self {
        Self {
            host: String::new(),
            port: 1883,
            username: String::new(),
            tls: false,
            client_id: DEFAULT_CLIENT_ID.to_string(),
            base_topic: String::new(),
        }
    }
}

/// `[homeassistant]` section: the optional discovery layer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HomeAssistantConfig {
    /// Publish Home Assistant MQTT discovery messages.
    pub discovery: bool,
    pub discovery_prefix: String,
    /// Topic of the birth message; discovery is re-published when `online`
    /// arrives there.
    pub birth_topic: String,
    /// Name of the bridge device and the group light.
    pub device_name: String,
}

impl Default for HomeAssistantConfig {
    fn default() -> Self {
        Self {
            discovery: true,
            discovery_prefix: DEFAULT_DISCOVERY_PREFIX.to_string(),
            birth_topic: DEFAULT_BIRTH_TOPIC.to_string(),
            device_name: "PC".to_string(),
        }
    }
}

/// `[lighting]` section.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LightingConfig {
    /// "Allow MQTT control": lets MQTT controllers such as Home Assistant
    /// change the lighting.
    pub allow_mqtt_control: bool,
    /// Frames per second while an effect or fade runs (5..=60).
    pub fps: u32,
    /// Re-apply the last MQTT lighting state when the bridge starts.
    pub restore_on_start: bool,
    /// Fade in seconds for commands without `transition`.
    pub default_transition: f64,
    /// Effect speed, 1..=100 (50 = default pace).
    pub effect_speed: u8,
    /// Length of the Sunrise effect in minutes.
    pub sunrise_minutes: f64,
    /// Flashes of the Notify effect.
    pub notify_flashes: u32,
    /// SDK layer priority while painting (iCUE itself uses 127).
    pub layer_priority: u8,
    /// SDK device ids that stay under iCUE.
    pub excluded_device_ids: Vec<String>,
    /// Device types that stay under iCUE, e.g. `headset`.
    pub excluded_device_types: Vec<String>,
    /// SDK device ids of controllers whose fans / strips each get a light.
    pub split_device_ids: Vec<String>,
    /// Names shown in Home Assistant instead of the model, keyed by SDK
    /// device id (or `<device id>#<part>` for one fan or strip).
    pub light_names: BTreeMap<String, String>,
}

impl Default for LightingConfig {
    fn default() -> Self {
        Self {
            allow_mqtt_control: true,
            fps: 30,
            restore_on_start: false,
            default_transition: 0.3,
            effect_speed: 50,
            sunrise_minutes: 15.0,
            notify_flashes: 3,
            layer_priority: 200,
            excluded_device_ids: Vec::new(),
            excluded_device_types: Vec::new(),
            split_device_ids: Vec::new(),
            light_names: BTreeMap::new(),
        }
    }
}

/// The whole config file.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub mqtt: MqttConfig,
    pub homeassistant: HomeAssistantConfig,
    pub lighting: LightingConfig,
}

/// `%APPDATA%\icue-mqtt-bridge` (roaming: settings).
pub fn config_dir() -> PathBuf {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join(APP_DIR)
}

/// `%LOCALAPPDATA%\icue-mqtt-bridge` (local: logs, state, SDK DLL).
pub fn data_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join(APP_DIR)
}

/// Default config path: `%APPDATA%\icue-mqtt-bridge\config.toml`.
pub fn default_config_path() -> PathBuf {
    config_dir().join("config.toml")
}

/// Where the last lighting state is kept for "restore on start".
pub fn state_path() -> PathBuf {
    data_dir().join("state.json")
}

impl Config {
    /// Reads the file; a missing file yields the defaults.
    pub fn load(path: &Path) -> Result<Config, ConfigError> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Config::default()),
            Err(source) => {
                return Err(ConfigError::Read {
                    path: path.to_path_buf(),
                    source,
                })
            }
        };
        let mut config: Config = toml::from_str(&text).map_err(|e| ConfigError::Parse {
            path: path.to_path_buf(),
            message: e.to_string(),
        })?;
        config.normalize();
        Ok(config)
    }

    /// Writes the file (creating the folder), via a temporary file so a
    /// crash cannot leave a half-written config.
    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        let wrap = |source| ConfigError::Write {
            path: path.to_path_buf(),
            source,
        };
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(wrap)?;
        }
        let body = toml::to_string_pretty(self).map_err(|e| ConfigError::Parse {
            path: path.to_path_buf(),
            message: e.to_string(),
        })?;
        let text = format!(
            "# icue-mqtt-bridge settings. The broker password is NOT stored here;\n# it lives in Windows Credential Manager (icue-mqtt-bridge set-password).\n\n{body}"
        );
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, text).map_err(wrap)?;
        std::fs::rename(&tmp, path).map_err(wrap)
    }

    /// Clamps values to their valid ranges and trims strings.
    pub fn normalize(&mut self) {
        self.mqtt.host = self.mqtt.host.trim().to_string();
        self.mqtt.username = self.mqtt.username.trim().to_string();
        self.mqtt.client_id = self.mqtt.client_id.trim().to_string();
        if self.mqtt.client_id.is_empty() {
            self.mqtt.client_id = DEFAULT_CLIENT_ID.to_string();
        }
        self.mqtt.base_topic = self.mqtt.base_topic.trim().trim_matches('/').to_string();
        if self.mqtt.port == 0 {
            self.mqtt.port = 1883;
        }
        let ha = &mut self.homeassistant;
        ha.discovery_prefix = ha.discovery_prefix.trim().trim_matches('/').to_string();
        if ha.discovery_prefix.is_empty() {
            ha.discovery_prefix = DEFAULT_DISCOVERY_PREFIX.to_string();
        }
        ha.birth_topic = ha.birth_topic.trim().to_string();
        ha.device_name = ha.device_name.trim().to_string();
        if ha.device_name.is_empty() {
            ha.device_name = "PC".to_string();
        }
        let l = &mut self.lighting;
        l.fps = l.fps.clamp(5, 60);
        l.effect_speed = l.effect_speed.clamp(1, 100);
        if !l.default_transition.is_finite() || l.default_transition < 0.0 {
            l.default_transition = 0.0;
        }
        l.default_transition = l.default_transition.min(60.0);
        if !l.sunrise_minutes.is_finite() || l.sunrise_minutes <= 0.0 {
            l.sunrise_minutes = 15.0;
        }
        l.notify_flashes = l.notify_flashes.clamp(1, 20);
        // Must stay above iCUE's own layer (127) to cover the profile.
        l.layer_priority = l.layer_priority.max(128);
    }

    /// The effective base topic.
    pub fn base_topic(&self) -> String {
        if self.mqtt.base_topic.is_empty() {
            default_base_topic(&self.mqtt.client_id)
        } else {
            self.mqtt.base_topic.clone()
        }
    }

    pub fn topics(&self) -> Topics {
        Topics::new(&self.base_topic())
    }

    /// Whether a broker is configured at all.
    pub fn mqtt_configured(&self) -> bool {
        !self.mqtt.host.is_empty()
    }

    /// Connection settings; the password is supplied by the caller.
    pub fn mqtt_settings(&self, password: Option<String>) -> MqttSettings {
        MqttSettings {
            host: self.mqtt.host.clone(),
            port: self.mqtt.port,
            username: Some(self.mqtt.username.clone()).filter(|u| !u.is_empty()),
            password,
            tls: self.mqtt.tls,
            client_id: self.mqtt.client_id.clone(),
        }
    }

    /// The part of the configuration the state machine needs.
    pub fn engine_config(&self, sw_version: &str) -> EngineConfig {
        let ha = &self.homeassistant;
        EngineConfig {
            topics: self.topics(),
            discovery: ha.discovery.then(|| DiscoveryConfig {
                prefix: ha.discovery_prefix.clone(),
                client_id: self.mqtt.client_id.clone(),
                device_name: ha.device_name.clone(),
                sw_version: sw_version.to_string(),
            }),
            birth_topic: Some(ha.birth_topic.clone()).filter(|t| ha.discovery && !t.is_empty()),
            fps: self.lighting.fps,
            default_transition: self.lighting.default_transition,
            sunrise_secs: self.lighting.sunrise_minutes * 60.0,
            notify_flashes: self.lighting.notify_flashes,
            excluded_ids: self.lighting.excluded_device_ids.clone(),
            excluded_types: self.lighting.excluded_device_types.clone(),
            split_ids: self.lighting.split_device_ids.clone(),
            names: self.lighting.light_names.clone(),
            mqtt_control: self.lighting.allow_mqtt_control,
            effect_speed: self.lighting.effect_speed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_the_spec() {
        let c = Config::default();
        assert!(
            c.lighting.allow_mqtt_control,
            "MQTT control is on by default"
        );
        assert!(c.homeassistant.discovery, "discovery is on by default");
        assert!(!c.lighting.restore_on_start);
        assert_eq!(c.lighting.fps, 30);
        assert_eq!(c.base_topic(), "icue/icue_mqtt_bridge");
        assert!(!c.mqtt_configured());
    }

    #[test]
    fn round_trips_through_toml_without_secrets() {
        let dir = std::env::temp_dir().join(format!("icue-cfg-test-{}", std::process::id()));
        let path = dir.join("nested").join("config.toml");
        let mut c = Config::default();
        c.mqtt.host = "192.168.1.2".into();
        c.mqtt.username = "bridge".into();
        c.mqtt.base_topic = "icue/pc".into();
        c.lighting.excluded_device_types = vec!["headset".into()];
        c.lighting.split_device_ids = vec!["{751e73bf-c6e7}".into()];
        c.lighting
            .light_names
            .insert("{751e73bf-c6e7}#ql_fan_1".into(), "Front fan, top".into());
        c.lighting.allow_mqtt_control = false;
        c.save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            !text.to_lowercase().contains("password ="),
            "no password key in the file"
        );
        assert_eq!(Config::load(&path).unwrap(), c);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn missing_file_gives_defaults_and_partial_files_are_filled_in() {
        let missing = std::env::temp_dir().join("icue-definitely-missing-config.toml");
        assert_eq!(Config::load(&missing).unwrap(), Config::default());
        let c: Config = toml::from_str("[mqtt]\nhost = \"broker\"\n").unwrap();
        assert_eq!(c.mqtt.host, "broker");
        assert_eq!(c.mqtt.port, 1883);
        assert!(c.homeassistant.discovery);
    }

    #[test]
    fn invalid_files_report_the_path() {
        let path = std::env::temp_dir().join(format!("icue-bad-{}.toml", std::process::id()));
        std::fs::write(&path, "this is = = not toml").unwrap();
        let err = Config::load(&path).unwrap_err().to_string();
        assert!(err.contains("not valid"));
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn normalize_clamps_and_trims() {
        let mut c = Config::default();
        c.mqtt.client_id = "  ".into();
        c.mqtt.base_topic = "/icue/pc/".into();
        c.lighting.fps = 1000;
        c.lighting.effect_speed = 0;
        c.lighting.layer_priority = 5;
        c.lighting.default_transition = f64::NAN;
        c.homeassistant.discovery_prefix = " /ha/ ".into();
        c.normalize();
        assert_eq!(c.mqtt.client_id, DEFAULT_CLIENT_ID);
        assert_eq!(c.mqtt.base_topic, "icue/pc");
        assert_eq!(c.lighting.fps, 60);
        assert_eq!(c.lighting.effect_speed, 1);
        assert_eq!(c.lighting.layer_priority, 128);
        assert_eq!(c.lighting.default_transition, 0.0);
        assert_eq!(c.homeassistant.discovery_prefix, "ha");
    }

    #[test]
    fn engine_config_follows_the_settings() {
        let mut c = Config::default();
        c.mqtt.client_id = "pc1".into();
        c.lighting.sunrise_minutes = 2.0;
        let e = c.engine_config("1.2.3");
        assert_eq!(e.topics.base(), "icue/pc1");
        assert_eq!(e.sunrise_secs, 120.0);
        assert_eq!(e.discovery.as_ref().unwrap().sw_version, "1.2.3");
        assert_eq!(e.birth_topic.as_deref(), Some("homeassistant/status"));
        c.homeassistant.discovery = false;
        let e = c.engine_config("1.2.3");
        assert!(e.discovery.is_none() && e.birth_topic.is_none());
    }
}
