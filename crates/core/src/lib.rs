//! Core of icue-mqtt-bridge: the state machine and everything around it
//! that does not need a window.
//!
//! * [`engine`] - the state machine (sources, "Allow MQTT control", on / off /
//!   dark / release, effects, publishing). Pure logic behind two traits.
//! * [`runtime`] - the engine on its own thread, wired to the real iCUE SDK
//!   and the real broker.
//! * [`config`] - the TOML config file.
//! * [`credentials`] - the broker password in Windows Credential Manager.
//! * [`platform`] - single instance, autostart, console.
//! * [`logging`] - the rolling log file.

pub mod config;
pub mod credentials;
pub mod engine;
pub mod logging;
pub mod platform;
pub mod runtime;

#[cfg(test)]
mod engine_tests;

pub use config::Config;
pub use engine::{
    BackendDevice, BackendError, BackendLed, DeviceView, Engine, EngineConfig, Input, LightView,
    LightingBackend, Mode, PersistedState, Publisher, Snapshot,
};
pub use runtime::{Bridge, BridgeOptions};
