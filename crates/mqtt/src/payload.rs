//! Command and state payloads. Both follow the Home Assistant MQTT JSON
//! light schema so any controller that speaks it works unchanged.

use icue_effects::{Effect, Rgb};
use serde_json::{json, Value};

/// Name of the pseudo effect that means "show the iCUE profile". Lights
/// report it while iCUE is in charge, and selecting it hands a light back.
pub const ICUE_PROFILE_EFFECT: &str = "iCUE profile";

fn is_icue_profile(name: &str) -> bool {
    let key: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    key == "icueprofile" || key == "icue"
}

/// A parsed `<base>/<light_id>/set` payload. Every field is optional; missing
/// fields keep their current value.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct LightCommand {
    /// `Some(true)` = ON, `Some(false)` = OFF.
    pub state: Option<bool>,
    pub color: Option<Rgb>,
    /// 0..=255.
    pub brightness: Option<u8>,
    pub effect: Option<Effect>,
    /// Fade time in seconds.
    pub transition: Option<f64>,
    /// The pseudo effect [`ICUE_PROFILE_EFFECT`] was selected: hand this
    /// light back to iCUE.
    pub use_icue_profile: bool,
}

impl LightCommand {
    /// A command that changes something even without an explicit `state`.
    pub fn has_light_fields(&self) -> bool {
        self.color.is_some()
            || self.brightness.is_some()
            || self.effect.is_some()
            || self.use_icue_profile
    }
}

/// Why a command payload was rejected.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum CommandError {
    #[error("payload is not valid UTF-8")]
    NotUtf8,
    #[error("payload is not JSON, ON or OFF")]
    NotJson,
    #[error("payload must be a JSON object")]
    NotAnObject,
    #[error("invalid value for \"{0}\"")]
    InvalidField(&'static str),
    #[error("unknown effect \"{0}\"")]
    UnknownEffect(String),
    #[error("command has no state, color, brightness or effect")]
    Empty,
}

fn parse_state(text: &str) -> Option<bool> {
    match text.trim().to_ascii_uppercase().as_str() {
        "ON" => Some(true),
        "OFF" => Some(false),
        _ => None,
    }
}

fn channel(value: Option<&Value>) -> Option<u8> {
    let n = value?.as_f64()?;
    if !n.is_finite() {
        return None;
    }
    Some(n.round().clamp(0.0, 255.0) as u8)
}

/// Parses a light command. Accepts the JSON schema (`state`, `color` with
/// `r`/`g`/`b`, `brightness`, `effect`, `transition`) and, for convenience
/// with plain MQTT clients, the bare payloads `ON` and `OFF`.
pub fn parse_light_command(payload: &[u8]) -> Result<LightCommand, CommandError> {
    let text = std::str::from_utf8(payload).map_err(|_| CommandError::NotUtf8)?;
    if let Some(on) = parse_state(text) {
        return Ok(LightCommand {
            state: Some(on),
            ..Default::default()
        });
    }
    let value: Value = serde_json::from_str(text).map_err(|_| CommandError::NotJson)?;
    let obj = value.as_object().ok_or(CommandError::NotAnObject)?;
    let mut cmd = LightCommand::default();

    if let Some(state) = obj.get("state") {
        let on = state
            .as_str()
            .and_then(parse_state)
            .or_else(|| state.as_bool())
            .ok_or(CommandError::InvalidField("state"))?;
        cmd.state = Some(on);
    }
    if let Some(color) = obj.get("color") {
        let c = color
            .as_object()
            .ok_or(CommandError::InvalidField("color"))?;
        match (
            channel(c.get("r")),
            channel(c.get("g")),
            channel(c.get("b")),
        ) {
            (Some(r), Some(g), Some(b)) => cmd.color = Some(Rgb::new(r, g, b)),
            _ => return Err(CommandError::InvalidField("color")),
        }
    }
    if let Some(brightness) = obj.get("brightness") {
        cmd.brightness =
            Some(channel(Some(brightness)).ok_or(CommandError::InvalidField("brightness"))?);
    }
    if let Some(effect) = obj.get("effect") {
        let name = effect
            .as_str()
            .ok_or(CommandError::InvalidField("effect"))?;
        if is_icue_profile(name) {
            cmd.use_icue_profile = true;
        } else {
            cmd.effect = Some(
                Effect::from_name(name).ok_or_else(|| CommandError::UnknownEffect(name.into()))?,
            );
        }
    }
    // Home Assistant's `flash: short | long` arrives as a number of seconds;
    // it maps to the Notify effect (flash, then return to the previous state).
    if obj.contains_key("flash") && cmd.effect.is_none() && !cmd.use_icue_profile {
        cmd.effect = Some(Effect::Notify);
    }
    if let Some(transition) = obj.get("transition") {
        let secs = transition
            .as_f64()
            .filter(|s| s.is_finite() && *s >= 0.0)
            .ok_or(CommandError::InvalidField("transition"))?;
        cmd.transition = Some(secs.min(3600.0));
    }
    if cmd.state.is_none() && !cmd.has_light_fields() {
        return Err(CommandError::Empty);
    }
    Ok(cmd)
}

/// Parses an effect speed payload: a number 1..=100 (decimals are rounded).
pub fn parse_effect_speed(payload: &[u8]) -> Option<u8> {
    let text = std::str::from_utf8(payload).ok()?;
    let n: f64 = text.trim().parse().ok()?;
    if !n.is_finite() {
        return None;
    }
    Some(n.round().clamp(1.0, 100.0) as u8)
}

/// What a light shows, as published on its state topic.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LightReport {
    /// The bridge paints black.
    Off {
        color: Rgb,
        brightness: u8,
        effect: Effect,
    },
    /// The iCUE profile is visible; the bridge does not know its colours.
    Icue,
    /// The bridge paints this colour / effect.
    Mqtt {
        color: Rgb,
        brightness: u8,
        effect: Effect,
    },
}

/// Serialises a state payload. `source` is an extra key that JSON-schema
/// controllers ignore; Home Assistant shows it as an attribute.
pub fn light_state_json(report: &LightReport) -> String {
    let value = match *report {
        LightReport::Icue => {
            json!({ "state": "ON", "source": "icue", "effect": ICUE_PROFILE_EFFECT })
        }
        LightReport::Off {
            color,
            brightness,
            effect,
        } => json!({
            "state": "OFF",
            "source": "mqtt",
            "color_mode": "rgb",
            "color": { "r": color.r, "g": color.g, "b": color.b },
            "brightness": brightness,
            "effect": effect.name(),
        }),
        LightReport::Mqtt {
            color,
            brightness,
            effect,
        } => json!({
            "state": "ON",
            "source": "mqtt",
            "color_mode": "rgb",
            "color": { "r": color.r, "g": color.g, "b": color.b },
            "brightness": brightness,
            "effect": effect.name(),
        }),
    };
    value.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_full_home_assistant_command() {
        let cmd = parse_light_command(
            br#"{"state":"ON","color":{"r":255,"g":10,"b":0},"brightness":128,"effect":"Rainbow wave","transition":2.5}"#,
        )
        .unwrap();
        assert_eq!(
            cmd,
            LightCommand {
                state: Some(true),
                color: Some(Rgb::new(255, 10, 0)),
                brightness: Some(128),
                effect: Some(Effect::RainbowWave),
                transition: Some(2.5),
                use_icue_profile: false,
            }
        );
    }

    #[test]
    fn parses_minimal_and_plain_payloads() {
        assert_eq!(parse_light_command(b"OFF").unwrap().state, Some(false));
        assert_eq!(parse_light_command(b" on ").unwrap().state, Some(true));
        assert_eq!(
            parse_light_command(br#"{"state":"OFF","transition":3}"#).unwrap(),
            LightCommand {
                state: Some(false),
                transition: Some(3.0),
                ..Default::default()
            }
        );
        let only_brightness = parse_light_command(br#"{"brightness":40}"#).unwrap();
        assert_eq!(only_brightness.state, None);
        assert_eq!(only_brightness.brightness, Some(40));
    }

    #[test]
    fn clamps_out_of_range_numbers() {
        let cmd = parse_light_command(
            br#"{"state":"ON","color":{"r":300,"g":-5,"b":12.6},"brightness":999,"transition":100000}"#,
        )
        .unwrap();
        assert_eq!(cmd.color, Some(Rgb::new(255, 0, 13)));
        assert_eq!(cmd.brightness, Some(255));
        assert_eq!(cmd.transition, Some(3600.0));
    }

    #[test]
    fn rejects_bad_payloads() {
        assert_eq!(
            parse_light_command(&[0xff, 0xfe]),
            Err(CommandError::NotUtf8)
        );
        assert_eq!(parse_light_command(b"hello"), Err(CommandError::NotJson));
        assert_eq!(parse_light_command(b"[1]"), Err(CommandError::NotAnObject));
        assert_eq!(parse_light_command(b"{}"), Err(CommandError::Empty));
        assert_eq!(
            parse_light_command(br#"{"state":"MAYBE"}"#),
            Err(CommandError::InvalidField("state"))
        );
        assert_eq!(
            parse_light_command(br#"{"color":{"r":1,"g":2}}"#),
            Err(CommandError::InvalidField("color"))
        );
        assert_eq!(
            parse_light_command(br#"{"state":"ON","effect":"Disco"}"#),
            Err(CommandError::UnknownEffect("Disco".into()))
        );
        assert_eq!(
            parse_light_command(br#"{"state":"ON","transition":-1}"#),
            Err(CommandError::InvalidField("transition"))
        );
    }

    #[test]
    fn effect_speed_payloads() {
        assert_eq!(parse_effect_speed(b"50"), Some(50));
        assert_eq!(parse_effect_speed(b" 72.6 "), Some(73));
        assert_eq!(parse_effect_speed(b"0"), Some(1));
        assert_eq!(parse_effect_speed(b"1000"), Some(100));
        assert_eq!(parse_effect_speed(b"fast"), None);
    }

    #[test]
    fn state_payloads_match_the_json_schema() {
        let on: Value = serde_json::from_str(&light_state_json(&LightReport::Mqtt {
            color: Rgb::new(1, 2, 3),
            brightness: 200,
            effect: Effect::Breathing,
        }))
        .unwrap();
        assert_eq!(
            on,
            json!({"state":"ON","source":"mqtt","color_mode":"rgb","color":{"r":1,"g":2,"b":3},"brightness":200,"effect":"Breathing"})
        );
        let icue: Value = serde_json::from_str(&light_state_json(&LightReport::Icue)).unwrap();
        assert_eq!(
            icue,
            json!({"state":"ON","source":"icue","effect":"iCUE profile"})
        );
        let off: Value = serde_json::from_str(&light_state_json(&LightReport::Off {
            color: Rgb::WHITE,
            brightness: 255,
            effect: Effect::Static,
        }))
        .unwrap();
        assert_eq!(off["state"], "OFF");
        assert_eq!(off["source"], "mqtt");
    }

    #[test]
    fn icue_profile_is_a_pseudo_effect() {
        for name in ["iCUE profile", "icue_profile", "ICUE"] {
            let cmd = parse_light_command(
                format!(r#"{{"state":"ON","effect":"{name}","transition":1}}"#).as_bytes(),
            )
            .unwrap();
            assert!(cmd.use_icue_profile, "{name}");
            assert_eq!(cmd.effect, None);
            assert_eq!(cmd.transition, Some(1.0));
        }
        assert!(parse_light_command(br#"{"effect":"iCUE profile"}"#).is_ok());
    }

    #[test]
    fn flash_maps_to_notify() {
        let cmd = parse_light_command(br#"{"state":"ON","flash":2}"#).unwrap();
        assert_eq!(cmd.effect, Some(Effect::Notify));
        let cmd = parse_light_command(br#"{"state":"ON","flash":10,"effect":"Candle"}"#).unwrap();
        assert_eq!(cmd.effect, Some(Effect::Candle), "an explicit effect wins");
    }
}
