//! The MQTT topic contract. Everything a controller needs is below one
//! configurable base topic; see the README for the full description.

/// Light id of the group light that drives all included devices.
pub const GROUP_LIGHT_ID: &str = "pc";
/// Payloads of the availability topics.
pub const PAYLOAD_ONLINE: &str = "online";
pub const PAYLOAD_OFFLINE: &str = "offline";

/// Ids that cannot be used for a light because they are bridge-level topics.
const RESERVED: [&str; 7] = [
    "status",
    "mqtt_control",
    "source",
    "use_icue_profile",
    "effect_speed",
    "sdk_state",
    "device_count",
];

/// Default base topic for a client id: `icue/<client_id>`.
pub fn default_base_topic(client_id: &str) -> String {
    format!("icue/{}", slug(client_id))
}

/// Lowercase ASCII letters, digits and `_`; everything else becomes `_`,
/// runs are collapsed and the ends trimmed.
pub fn slug(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last_sep = true;
    for c in text.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
            last_sep = false;
        } else if !last_sep {
            out.push('_');
            last_sep = true;
        }
    }
    while out.ends_with('_') {
        out.pop();
    }
    if out.is_empty() {
        out.push_str("device");
    }
    out
}

/// Stable light id for an SDK device: the model as a slug plus the first
/// eight hex digits of the SDK device id, e.g. `k70_rgb_tkl_8c95084a`.
/// The SDK device id is what makes it unique and stable.
pub fn light_id_for_device(model: &str, device_id: &str) -> String {
    let short: String = device_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(8)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    let id = format!(
        "{}_{}",
        slug(model),
        if short.is_empty() { "0" } else { &short }
    );
    if id == GROUP_LIGHT_ID || RESERVED.contains(&id.as_str()) {
        format!("{id}_device")
    } else {
        id
    }
}

/// A command topic the bridge listens on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Incoming {
    /// `<base>/<light_id>/set`
    LightSet(String),
    /// `<base>/effect_speed/set`
    EffectSpeedSet,
    /// `<base>/use_icue_profile`
    UseIcueProfile,
}

/// Builds and parses the topics below one base topic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Topics {
    base: String,
}

impl Topics {
    pub fn new(base: &str) -> Self {
        Self {
            base: base.trim().trim_matches('/').to_string(),
        }
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    /// Bridge availability (`online` / `offline`, retained, also the LWT).
    pub fn status(&self) -> String {
        format!("{}/status", self.base)
    }

    /// Retained `ON` / `OFF`: whether MQTT controllers may control the lighting.
    pub fn mqtt_control(&self) -> String {
        format!("{}/mqtt_control", self.base)
    }

    /// Retained `mqtt` / `icue`: who is painting at the moment.
    pub fn source(&self) -> String {
        format!("{}/source", self.base)
    }

    /// Command topic, any payload: hand the lighting back to iCUE.
    pub fn use_icue_profile(&self) -> String {
        format!("{}/use_icue_profile", self.base)
    }

    /// Retained SDK session state, e.g. `connected`.
    pub fn sdk_state(&self) -> String {
        format!("{}/sdk_state", self.base)
    }

    /// Retained number of devices the SDK reports.
    pub fn device_count(&self) -> String {
        format!("{}/device_count", self.base)
    }

    /// Command topic for the effect speed (number 1..100).
    pub fn effect_speed_set(&self) -> String {
        format!("{}/effect_speed/set", self.base)
    }

    /// Retained effect speed.
    pub fn effect_speed_state(&self) -> String {
        format!("{}/effect_speed/state", self.base)
    }

    pub fn light_set(&self, light_id: &str) -> String {
        format!("{}/{}/set", self.base, light_id)
    }

    pub fn light_state(&self, light_id: &str) -> String {
        format!("{}/{}/state", self.base, light_id)
    }

    /// Retained `online` / `offline` per light: offline while iCUE is not
    /// connected or the device is unplugged.
    pub fn light_availability(&self, light_id: &str) -> String {
        format!("{}/{}/availability", self.base, light_id)
    }

    /// Topic filters the bridge subscribes to.
    pub fn subscriptions(&self) -> Vec<String> {
        vec![format!("{}/+/set", self.base), self.use_icue_profile()]
    }

    /// Classifies an incoming topic; `None` for anything that is not a command.
    pub fn parse(&self, topic: &str) -> Option<Incoming> {
        let rest = topic.strip_prefix(&self.base)?.strip_prefix('/')?;
        if rest == "use_icue_profile" {
            return Some(Incoming::UseIcueProfile);
        }
        let id = rest.strip_suffix("/set")?;
        if id.is_empty() || id.contains('/') {
            return None;
        }
        if id == "effect_speed" {
            return Some(Incoming::EffectSpeedSet);
        }
        Some(Incoming::LightSet(id.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs_are_topic_safe() {
        assert_eq!(
            slug("K70 RGB TKL Champion Series"),
            "k70_rgb_tkl_champion_series"
        );
        assert_eq!(slug("  --Weird//Name++ "), "weird_name");
        assert_eq!(slug("#+/"), "device");
        assert_eq!(default_base_topic("My PC"), "icue/my_pc");
    }

    #[test]
    fn light_ids_are_stable_and_unique_per_device() {
        let a = light_id_for_device(
            "VENGEANCE RGB DDR5",
            "{b330a69a-39bd-4686-8f57-6211040ec62f}",
        );
        assert_eq!(a, "vengeance_rgb_ddr5_b330a69a");
        let b = light_id_for_device(
            "VENGEANCE RGB DDR5",
            "{c440a69a-39bd-4686-8f57-6211040ec62f}",
        );
        assert_ne!(a, b);
        assert_eq!(light_id_for_device("", ""), "device_0");
    }

    #[test]
    fn topics_follow_the_contract() {
        let t = Topics::new("/icue/pc/");
        assert_eq!(t.base(), "icue/pc");
        assert_eq!(t.status(), "icue/pc/status");
        assert_eq!(t.light_set("pc"), "icue/pc/pc/set");
        assert_eq!(t.light_state("kbd_1"), "icue/pc/kbd_1/state");
        assert_eq!(t.mqtt_control(), "icue/pc/mqtt_control");
        assert_eq!(t.source(), "icue/pc/source");
        assert_eq!(t.use_icue_profile(), "icue/pc/use_icue_profile");
        assert_eq!(
            t.subscriptions(),
            vec![
                "icue/pc/+/set".to_string(),
                "icue/pc/use_icue_profile".to_string()
            ]
        );
    }

    #[test]
    fn incoming_topics_are_classified() {
        let t = Topics::new("icue/pc");
        assert_eq!(
            t.parse("icue/pc/pc/set"),
            Some(Incoming::LightSet("pc".into()))
        );
        assert_eq!(
            t.parse("icue/pc/effect_speed/set"),
            Some(Incoming::EffectSpeedSet)
        );
        assert_eq!(
            t.parse("icue/pc/use_icue_profile"),
            Some(Incoming::UseIcueProfile)
        );
        assert_eq!(t.parse("icue/pc/pc/state"), None);
        assert_eq!(t.parse("icue/pc/a/b/set"), None);
        assert_eq!(t.parse("icue/pcx/pc/set"), None);
        assert_eq!(t.parse("other/pc/set"), None);
        assert_eq!(t.parse("icue/pc//set"), None);
    }
}
