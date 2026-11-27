//! The MQTT side of icue-mqtt-bridge.
//!
//! * [`topics`] - the topic contract below the base topic.
//! * [`payload`] - command parsing and state payloads (Home Assistant MQTT
//!   JSON light schema).
//! * [`client`] - the broker connection.
//!
//! Nothing here knows about Home Assistant discovery (see `icue-ha`) or the
//! iCUE SDK.

pub mod client;
pub mod payload;
pub mod topics;

pub use client::{test_connection, MqttEvent, MqttLink, MqttSettings};
pub use payload::{
    light_state_json, parse_effect_speed, parse_light_command, CommandError, LightCommand,
    LightReport, ICUE_PROFILE_EFFECT,
};
pub use topics::{
    default_base_topic, light_id_for_device, slug, Incoming, Topics, GROUP_LIGHT_ID,
    PAYLOAD_OFFLINE, PAYLOAD_ONLINE,
};
