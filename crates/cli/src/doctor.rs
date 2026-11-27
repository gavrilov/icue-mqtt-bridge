//! `doctor`: read-only checks of the iCUE SDK connection and the broker
//! login. Nothing is painted, published or stored.

use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use icue_core::config::Config;
use icue_core::credentials::{resolve_password, PASSWORD_ENV};
use icue_mqtt::{light_id_for_device, test_connection};
use icue_sdk::{DeviceInfo, Sdk, SdkEvent, SessionState};

use crate::BuildInfo;

const SDK_TIMEOUT: Duration = Duration::from_secs(8);
const MQTT_TIMEOUT: Duration = Duration::from_secs(8);

fn excluded(config: &Config, device: &DeviceInfo) -> bool {
    let l = &config.lighting;
    l.excluded_device_ids
        .iter()
        .any(|id| id.eq_ignore_ascii_case(&device.id))
        || l.excluded_device_types
            .iter()
            .any(|t| t.eq_ignore_ascii_case(device.device_type.as_str()))
}

fn check_sdk(config: &Config) -> bool {
    println!("iCUE SDK");
    let sdk = match Sdk::load_default() {
        Ok(sdk) => sdk,
        Err(err) => {
            println!("  [FAIL] {err}");
            return false;
        }
    };
    println!("  DLL: {}", sdk.dll_path().display());
    let (tx, rx) = mpsc::channel();
    if let Err(err) = sdk.connect(move |event| {
        let _ = tx.send(event);
    }) {
        println!("  [FAIL] CorsairConnect: {err}");
        return false;
    }
    let deadline = Instant::now() + SDK_TIMEOUT;
    let mut last = SessionState::Connecting;
    let mut connected = None;
    while Instant::now() < deadline {
        if let Ok(SdkEvent::Session { state, details }) =
            rx.recv_timeout(Duration::from_millis(200))
        {
            last = state;
            if state == SessionState::Connected {
                connected = Some(details);
                break;
            }
        }
    }
    let Some(details) = connected else {
        println!("  [FAIL] not connected (session state: {})", last.as_str());
        match last {
            SessionState::ConnectionRefused => println!(
                "         iCUE refused the connection: enable the SDK in iCUE (Settings > General/Software and Games > iCUE SDK)."
            ),
            _ => println!(
                "         Is iCUE 5 running in this user session, with the same rights (not \"as Administrator\")?"
            ),
        }
        return false;
    };
    println!(
        "  [ OK ] connected: iCUE {}, SDK server {}, SDK client {}",
        details.host, details.server, details.client
    );
    let devices = match sdk.devices() {
        Ok(devices) => devices,
        Err(err) => {
            println!("  [FAIL] CorsairGetDevices: {err}");
            return false;
        }
    };
    println!("  Devices: {}", devices.len());
    let mut paintable_total = 0;
    for d in &devices {
        let paintable = sdk.led_positions(&d.id).map(|leds| leds.len()).unwrap_or(0);
        let note = if excluded(config, d) {
            "excluded (stays under iCUE)"
        } else if paintable == 0 {
            "no paintable LEDs (no light)"
        } else {
            paintable_total += paintable;
            "included"
        };
        println!(
            "    - {:<30} {:<18} LEDs {:>3} (paintable {:>3})  {}",
            d.model,
            d.device_type.as_str(),
            d.led_count,
            paintable,
            note
        );
        println!(
            "      id {}  light id {}",
            d.id,
            light_id_for_device(&d.model, &d.id)
        );
        // What a "one light per part" split would be made of.
        let parts: Vec<String> = sdk
            .channel_devices(&d.id, d.channel_count)
            .iter()
            .flatten()
            .map(|p| format!("{} ({})", p.kind.label(), p.led_count))
            .collect();
        if parts.len() > 1 {
            let split = config
                .lighting
                .split_device_ids
                .iter()
                .any(|id| id.eq_ignore_ascii_case(&d.id));
            println!(
                "      parts: {}  [{}]",
                parts.join(", "),
                if split {
                    "one light per part"
                } else {
                    "one light for the device"
                }
            );
        }
    }
    if devices.is_empty() {
        println!("    (none - switch Device Memory Mode off in iCUE for devices that should be controllable)");
    }
    println!("  Paintable LEDs on included devices: {paintable_total}");
    // Dropping `sdk` disconnects; nothing was painted.
    true
}

fn check_mqtt(config: &Config) -> bool {
    println!("MQTT broker");
    if !config.mqtt_configured() {
        println!("  [FAIL] no broker configured (mqtt.host is empty)");
        return false;
    }
    let m = &config.mqtt;
    println!(
        "  {}:{}{}  user: {}  client id: {}",
        m.host,
        m.port,
        if m.tls { " (TLS)" } else { "" },
        if m.username.is_empty() {
            "(anonymous)"
        } else {
            &m.username
        },
        m.client_id
    );
    let password = resolve_password(&m.username, &m.host);
    let source = if std::env::var(PASSWORD_ENV).is_ok_and(|v| !v.is_empty()) {
        "environment variable"
    } else if password.is_some() {
        "Windows Credential Manager"
    } else {
        "none stored"
    };
    println!("  Password: {source}");
    match test_connection(&config.mqtt_settings(password), MQTT_TIMEOUT) {
        Ok(()) => {
            println!("  [ OK ] broker accepted the login");
            true
        }
        Err(err) => {
            println!("  [FAIL] {err}");
            false
        }
    }
}

pub fn run(config_path: &Path, build: BuildInfo) -> i32 {
    println!("icue-mqtt-bridge {} doctor", build.long_version());
    println!("This check changes nothing: no LED is painted and nothing is published.");
    println!();
    println!("Config: {}", config_path.display());
    let config = match Config::load(config_path) {
        Ok(config) => config,
        Err(err) => {
            println!("  [FAIL] {err}");
            return 1;
        }
    };
    if !config_path.exists() {
        println!("  (file does not exist yet; using defaults)");
    }
    println!("  Base topic: {}", config.base_topic());
    println!(
        "  Home Assistant discovery: {}",
        if config.homeassistant.discovery {
            format!("on (prefix {})", config.homeassistant.discovery_prefix)
        } else {
            "off".to_string()
        }
    );
    println!(
        "  Allow MQTT control: {}",
        if config.lighting.allow_mqtt_control {
            "on"
        } else {
            "off"
        }
    );
    println!();
    let sdk_ok = check_sdk(&config);
    println!();
    let mqtt_ok = check_mqtt(&config);
    println!();
    if sdk_ok && mqtt_ok {
        println!("All checks passed.");
        0
    } else {
        println!("Some checks failed.");
        1
    }
}
