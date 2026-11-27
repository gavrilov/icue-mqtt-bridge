//! Home Assistant MQTT discovery.
//!
//! This is an optional layer on top of the topic contract in `icue-mqtt`: it
//! only describes the existing topics to Home Assistant's built-in MQTT
//! integration (light, binary_sensor, sensor, number, button). The bridge
//! works the same with discovery switched off.

use icue_effects::Effect;
use icue_mqtt::{
    slug, Topics, GROUP_LIGHT_ID, ICUE_PROFILE_EFFECT, PAYLOAD_OFFLINE, PAYLOAD_ONLINE,
};
use serde_json::{json, Value};

/// Default discovery prefix of Home Assistant.
pub const DEFAULT_DISCOVERY_PREFIX: &str = "homeassistant";
/// Topic and payload of Home Assistant's birth message.
pub const DEFAULT_BIRTH_TOPIC: &str = "homeassistant/status";
pub const BIRTH_PAYLOAD: &str = "online";
/// Payload sent by the "Use iCUE profile" button.
pub const BUTTON_PAYLOAD: &str = "PRESS";

/// Settings that shape the discovery messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveryConfig {
    /// Discovery prefix, normally `homeassistant`.
    pub prefix: String,
    /// MQTT client id; makes ids unique when several PCs run a bridge.
    pub client_id: String,
    /// Name of the bridge device and of the group light, e.g. `PC`.
    pub device_name: String,
    /// Bridge version shown in the device info.
    pub sw_version: String,
}

/// One SDK device that gets its own light.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceLight {
    /// Topic id, see `icue_mqtt::light_id_for_device`.
    pub light_id: String,
    /// Stable key the unique_id is derived from: the SDK device id, or the
    /// SDK device id plus a part suffix for one fan or strip of a controller.
    pub sdk_device_id: String,
    /// Name shown in Home Assistant (the model, or a name set by the user).
    pub name: String,
    /// Device model, e.g. `Commander CORE XT` or `QL fan`.
    pub model: String,
    /// For a part of a controller: the key of the controller's own light,
    /// so Home Assistant shows the part below it. `None` hangs the device
    /// off the bridge.
    pub parent: Option<String>,
    /// Device type name, e.g. `keyboard`.
    pub device_type: String,
}

/// A retained message for the discovery prefix. An empty payload removes the
/// entity from Home Assistant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveryMessage {
    pub topic: String,
    pub payload: String,
}

impl DiscoveryConfig {
    /// Node id used in discovery topics and unique ids: `icue_<client_id>`.
    pub fn node_id(&self) -> String {
        format!("icue_{}", slug(&self.client_id))
    }

    fn topic(&self, component: &str, object_id: &str) -> String {
        format!(
            "{}/{}/{}/{}/config",
            self.prefix.trim_matches('/'),
            component,
            self.node_id(),
            object_id
        )
    }

    fn origin(&self) -> Value {
        json!({
            "name": "icue-mqtt-bridge",
            "sw_version": self.sw_version,
            "support_url": "https://github.com/gavrilov/icue-mqtt-bridge",
        })
    }

    fn bridge_identifier(&self) -> String {
        format!("{}_bridge", self.node_id())
    }

    fn bridge_device(&self) -> Value {
        json!({
            "identifiers": [self.bridge_identifier()],
            "name": self.device_name,
            "manufacturer": "icue-mqtt-bridge",
            "model": "Corsair iCUE lighting bridge",
            "sw_version": self.sw_version,
        })
    }
}

fn availability(topics: &[String]) -> Value {
    Value::Array(
        topics
            .iter()
            .map(|t| {
                json!({
                    "topic": t,
                    "payload_available": PAYLOAD_ONLINE,
                    "payload_not_available": PAYLOAD_OFFLINE,
                })
            })
            .collect(),
    )
}

fn light_payload(
    cfg: &DiscoveryConfig,
    topics: &Topics,
    light_id: &str,
    unique_id: &str,
    device: Value,
) -> Value {
    // The real effects plus the pseudo effect that hands the light to iCUE.
    let effects: Vec<&str> = Effect::ALL
        .iter()
        .map(|e| e.name())
        .chain([ICUE_PROFILE_EFFECT])
        .collect();
    json!({
        "schema": "json",
        // The light is the main feature of its device, so it takes the device name.
        "name": null,
        "unique_id": unique_id,
        "command_topic": topics.light_set(light_id),
        "state_topic": topics.light_state(light_id),
        "brightness": true,
        "supported_color_modes": ["rgb"],
        "effect": true,
        "effect_list": effects,
        "json_attributes_topic": topics.light_state(light_id),
        "json_attributes_template": "{{ {'source': value_json.source | default('unknown')} | tojson }}",
        "availability": availability(&[topics.status(), topics.light_availability(light_id)]),
        "availability_mode": "all",
        "qos": 1,
        "icon": "mdi:led-strip-variant",
        "device": device,
        "origin": cfg.origin(),
    })
}

/// Discovery for the bridge device: the group light and the status / control
/// entities.
pub fn bridge_messages(cfg: &DiscoveryConfig, topics: &Topics) -> Vec<DiscoveryMessage> {
    let node = cfg.node_id();
    let bridge_availability = availability(&[topics.status()]);
    let mut out = Vec::new();
    let mut push = |component: &str, object: &str, payload: Value| {
        out.push(DiscoveryMessage {
            topic: cfg.topic(component, object),
            payload: payload.to_string(),
        });
    };

    push(
        "light",
        GROUP_LIGHT_ID,
        light_payload(
            cfg,
            topics,
            GROUP_LIGHT_ID,
            &format!("{node}_{GROUP_LIGHT_ID}"),
            cfg.bridge_device(),
        ),
    );
    push(
        "binary_sensor",
        "mqtt_control",
        json!({
            "name": "MQTT control allowed",
            "unique_id": format!("{node}_mqtt_control"),
            "state_topic": topics.mqtt_control(),
            "payload_on": "ON",
            "payload_off": "OFF",
            "icon": "mdi:remote",
            "availability": bridge_availability,
            "device": cfg.bridge_device(),
            "origin": cfg.origin(),
        }),
    );
    push(
        "sensor",
        "source",
        json!({
            "name": "Lighting source",
            "unique_id": format!("{node}_source"),
            "state_topic": topics.source(),
            "device_class": "enum",
            "options": ["mqtt", "icue"],
            "icon": "mdi:swap-horizontal",
            "availability": bridge_availability,
            "device": cfg.bridge_device(),
            "origin": cfg.origin(),
        }),
    );
    push(
        "number",
        "effect_speed",
        json!({
            "name": "Effect speed",
            "unique_id": format!("{node}_effect_speed"),
            "command_topic": topics.effect_speed_set(),
            "state_topic": topics.effect_speed_state(),
            "min": 1,
            "max": 100,
            "step": 1,
            "mode": "slider",
            "entity_category": "config",
            "icon": "mdi:speedometer",
            "availability": bridge_availability,
            "device": cfg.bridge_device(),
            "origin": cfg.origin(),
        }),
    );
    push(
        "button",
        "use_icue_profile",
        json!({
            "name": "Use iCUE profile",
            "unique_id": format!("{node}_use_icue_profile"),
            "command_topic": topics.use_icue_profile(),
            "payload_press": BUTTON_PAYLOAD,
            "icon": "mdi:backup-restore",
            "availability": bridge_availability,
            "device": cfg.bridge_device(),
            "origin": cfg.origin(),
        }),
    );
    push(
        "sensor",
        "sdk_state",
        json!({
            "name": "SDK session state",
            "unique_id": format!("{node}_sdk_state"),
            "state_topic": topics.sdk_state(),
            "entity_category": "diagnostic",
            "icon": "mdi:lan-connect",
            "availability": bridge_availability,
            "device": cfg.bridge_device(),
            "origin": cfg.origin(),
        }),
    );
    push(
        "sensor",
        "device_count",
        json!({
            "name": "Devices",
            "unique_id": format!("{node}_device_count"),
            "state_topic": topics.device_count(),
            "state_class": "measurement",
            "entity_category": "diagnostic",
            "icon": "mdi:counter",
            "availability": bridge_availability,
            "device": cfg.bridge_device(),
            "origin": cfg.origin(),
        }),
    );
    out
}

/// Stable unique id for a device light, derived from the SDK device id.
pub fn device_unique_id(cfg: &DiscoveryConfig, sdk_device_id: &str) -> String {
    format!("{}_{}", cfg.node_id(), slug(sdk_device_id))
}

/// Discovery for one SDK device.
pub fn device_light_message(
    cfg: &DiscoveryConfig,
    topics: &Topics,
    light: &DeviceLight,
) -> DiscoveryMessage {
    let unique_id = device_unique_id(cfg, &light.sdk_device_id);
    let device = json!({
        "identifiers": [unique_id],
        "name": light.name,
        "manufacturer": "Corsair",
        "model": light.model,
        "via_device": match &light.parent {
            Some(parent) => device_unique_id(cfg, parent),
            None => cfg.bridge_identifier(),
        },
    });
    DiscoveryMessage {
        topic: cfg.topic("light", &light.light_id),
        payload: light_payload(cfg, topics, &light.light_id, &unique_id, device).to_string(),
    }
}

/// Removes the light of a device that is now excluded.
pub fn remove_device_light_message(cfg: &DiscoveryConfig, light_id: &str) -> DiscoveryMessage {
    DiscoveryMessage {
        topic: cfg.topic("light", light_id),
        payload: String::new(),
    }
}

/// Removes everything [`bridge_messages`] created (used when discovery is
/// switched off in the settings).
pub fn remove_bridge_messages(cfg: &DiscoveryConfig, topics: &Topics) -> Vec<DiscoveryMessage> {
    bridge_messages(cfg, topics)
        .into_iter()
        .map(|m| DiscoveryMessage {
            topic: m.topic,
            payload: String::new(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> DiscoveryConfig {
        DiscoveryConfig {
            prefix: "homeassistant".into(),
            client_id: "icue-mqtt-bridge".into(),
            device_name: "PC".into(),
            sw_version: "0.1.0".into(),
        }
    }

    fn parsed(m: &DiscoveryMessage) -> Value {
        serde_json::from_str(&m.payload).unwrap()
    }

    #[test]
    fn bridge_discovery_covers_all_entities() {
        let topics = Topics::new("icue/pc");
        let msgs = bridge_messages(&cfg(), &topics);
        let topics_list: Vec<&str> = msgs.iter().map(|m| m.topic.as_str()).collect();
        assert_eq!(
            topics_list,
            vec![
                "homeassistant/light/icue_icue_mqtt_bridge/pc/config",
                "homeassistant/binary_sensor/icue_icue_mqtt_bridge/mqtt_control/config",
                "homeassistant/sensor/icue_icue_mqtt_bridge/source/config",
                "homeassistant/number/icue_icue_mqtt_bridge/effect_speed/config",
                "homeassistant/button/icue_icue_mqtt_bridge/use_icue_profile/config",
                "homeassistant/sensor/icue_icue_mqtt_bridge/sdk_state/config",
                "homeassistant/sensor/icue_icue_mqtt_bridge/device_count/config",
            ]
        );
        // Every entity has a unique id, belongs to the bridge device and
        // goes unavailable with the bridge.
        let mut ids = std::collections::HashSet::new();
        for m in &msgs {
            let v = parsed(m);
            assert!(ids.insert(v["unique_id"].as_str().unwrap().to_string()));
            assert_eq!(
                v["device"]["identifiers"][0],
                "icue_icue_mqtt_bridge_bridge"
            );
            assert_eq!(v["availability"][0]["topic"], "icue/pc/status");
            assert_eq!(v["origin"]["name"], "icue-mqtt-bridge");
        }
    }

    #[test]
    fn group_light_uses_the_json_schema_with_rgb_brightness_and_effects() {
        let topics = Topics::new("icue/pc");
        let v = parsed(&bridge_messages(&cfg(), &topics)[0]);
        assert_eq!(v["schema"], "json");
        assert_eq!(v["name"], Value::Null);
        assert_eq!(v["device"]["name"], "PC");
        assert_eq!(v["command_topic"], "icue/pc/pc/set");
        assert_eq!(v["state_topic"], "icue/pc/pc/state");
        assert_eq!(v["brightness"], true);
        assert_eq!(v["supported_color_modes"], json!(["rgb"]));
        assert_eq!(v["effect"], true);
        assert_eq!(
            v["effect_list"],
            json!([
                "Static",
                "Breathing",
                "Color cycle",
                "Rainbow wave",
                "Color wave",
                "Candle",
                "Notify",
                "Sunrise",
                "iCUE profile"
            ])
        );
        assert_eq!(v["availability_mode"], "all");
        assert_eq!(v["availability"][1]["topic"], "icue/pc/pc/availability");
        assert_eq!(v["availability"][1]["payload_not_available"], "offline");
    }

    #[test]
    fn status_entities_point_at_the_contract_topics() {
        let topics = Topics::new("icue/pc");
        let msgs = bridge_messages(&cfg(), &topics);
        let control = parsed(&msgs[1]);
        assert_eq!(control["state_topic"], "icue/pc/mqtt_control");
        assert_eq!(control["payload_on"], "ON");
        assert!(control.get("command_topic").is_none(), "read-only");
        let source = parsed(&msgs[2]);
        assert_eq!(source["state_topic"], "icue/pc/source");
        assert_eq!(source["options"], json!(["mqtt", "icue"]));
        let speed = parsed(&msgs[3]);
        assert_eq!(speed["command_topic"], "icue/pc/effect_speed/set");
        assert_eq!(speed["state_topic"], "icue/pc/effect_speed/state");
        assert_eq!(
            (speed["min"].as_i64(), speed["max"].as_i64()),
            (Some(1), Some(100))
        );
        let button = parsed(&msgs[4]);
        assert_eq!(button["command_topic"], "icue/pc/use_icue_profile");
        assert_eq!(parsed(&msgs[5])["entity_category"], "diagnostic");
        assert_eq!(parsed(&msgs[6])["state_topic"], "icue/pc/device_count");
    }

    #[test]
    fn device_light_has_a_stable_unique_id_from_the_sdk_device_id() {
        let topics = Topics::new("icue/pc");
        let light = DeviceLight {
            light_id: "k70_rgb_tkl_8c95084a".into(),
            sdk_device_id: "{8c95084a-a3e6-4792-8b2b-40dc2f1ef36e}".into(),
            name: "K70 RGB TKL".into(),
            model: "K70 RGB TKL".into(),
            device_type: "keyboard".into(),
            parent: None,
        };
        let m = device_light_message(&cfg(), &topics, &light);
        assert_eq!(
            m.topic,
            "homeassistant/light/icue_icue_mqtt_bridge/k70_rgb_tkl_8c95084a/config"
        );
        let v = parsed(&m);
        assert_eq!(
            v["unique_id"],
            "icue_icue_mqtt_bridge_8c95084a_a3e6_4792_8b2b_40dc2f1ef36e"
        );
        assert_eq!(v["device"]["name"], "K70 RGB TKL");
        assert_eq!(v["device"]["manufacturer"], "Corsair");
        assert_eq!(v["device"]["via_device"], "icue_icue_mqtt_bridge_bridge");
        assert_eq!(v["command_topic"], "icue/pc/k70_rgb_tkl_8c95084a/set");
        // Renaming the model must not change the unique id.
        let renamed = DeviceLight {
            name: "Desk keyboard".into(),
            ..light
        };
        let r = parsed(&device_light_message(&cfg(), &topics, &renamed));
        assert_eq!(r["unique_id"], v["unique_id"]);
        assert_eq!(r["device"]["name"], "Desk keyboard");
        assert_eq!(r["device"]["model"], "K70 RGB TKL");
    }

    #[test]
    fn a_part_of_a_controller_is_its_own_device_below_the_controller() {
        let topics = Topics::new("icue/pc");
        let part = DeviceLight {
            light_id: "commander_core_xt_751e73bf_ql_fan_2".into(),
            sdk_device_id: "{751e73bf-c6e7}#ql_fan_2".into(),
            name: "Commander CORE XT QL fan 2".into(),
            model: "QL fan".into(),
            device_type: "fan_led_controller".into(),
            parent: Some("{751e73bf-c6e7}".into()),
        };
        let v = parsed(&device_light_message(&cfg(), &topics, &part));
        assert_eq!(
            v["unique_id"],
            "icue_icue_mqtt_bridge_751e73bf_c6e7_ql_fan_2"
        );
        assert_eq!(v["device"]["identifiers"][0], v["unique_id"]);
        assert_eq!(v["device"]["name"], "Commander CORE XT QL fan 2");
        assert_eq!(v["device"]["model"], "QL fan");
        assert_eq!(
            v["device"]["via_device"],
            "icue_icue_mqtt_bridge_751e73bf_c6e7"
        );
        assert_eq!(
            v["command_topic"],
            "icue/pc/commander_core_xt_751e73bf_ql_fan_2/set"
        );
    }

    #[test]
    fn removal_messages_are_empty_retained_payloads_on_the_same_topics() {
        let topics = Topics::new("icue/pc");
        let rm = remove_device_light_message(&cfg(), "kbd_1");
        assert_eq!(
            rm.topic,
            "homeassistant/light/icue_icue_mqtt_bridge/kbd_1/config"
        );
        assert!(rm.payload.is_empty());
        let all = remove_bridge_messages(&cfg(), &topics);
        assert_eq!(all.len(), 7);
        assert!(all.iter().all(|m| m.payload.is_empty()));
    }

    #[test]
    fn custom_prefix_and_client_id_are_respected() {
        let c = DiscoveryConfig {
            prefix: "/ha-test/".into(),
            client_id: "Gaming PC".into(),
            ..cfg()
        };
        let msgs = bridge_messages(&c, &Topics::new("icue/gaming_pc"));
        assert_eq!(msgs[0].topic, "ha-test/light/icue_gaming_pc/pc/config");
    }
}
