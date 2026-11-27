//! The bridge state machine.
//!
//! The engine owns the truth about every light: who is painting it (an MQTT
//! controller or iCUE), which colour / brightness / effect was commanded, and
//! what was last sent to the SDK. It is synchronous and deterministic: inputs
//! arrive through [`Engine::handle`], time is passed in, and all side effects
//! go through the [`LightingBackend`] and [`Publisher`] traits, so the whole
//! behaviour is unit tested with mocks (see `engine_tests.rs`).
//!
//! Lighting sources:
//!
//! * `Icue`  - the bridge paints alpha 0, the iCUE profile is visible.
//! * `Off`   - the bridge paints opaque black on its layer (dark).
//! * `On`    - the bridge paints the commanded colour / effect.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use icue_effects::{
    finite_duration, is_animating, normalize_positions, notify_color, notify_level, render,
    speed_multiplier, Effect, EffectParams, Rgb, Rgba,
};
use icue_ha::{
    bridge_messages, device_light_message, remove_device_light_message, DeviceLight,
    DiscoveryConfig, BIRTH_PAYLOAD,
};
use icue_mqtt::{
    light_id_for_device, light_state_json, parse_effect_speed, parse_light_command, slug, Incoming,
    LightCommand, LightReport, Topics, GROUP_LIGHT_ID, ICUE_PROFILE_EFFECT, PAYLOAD_OFFLINE,
    PAYLOAD_ONLINE,
};
use icue_sdk::SessionState;
use serde::{Deserialize, Serialize};

/// Errors a lighting backend can report.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BackendError {
    #[error("iCUE is not connected")]
    NotConnected,
    #[error("device not found")]
    DeviceNotFound,
    #[error("{0}")]
    Other(String),
}

/// One paintable LED as reported by the backend.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BackendLed {
    pub id: u32,
    pub x: f64,
    pub y: f64,
}

/// One fan, strip or module that is part of a device (a controller channel
/// device in SDK terms).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackendPart {
    /// Kind of part, e.g. `QL fan`.
    pub kind: String,
    pub led_count: usize,
}

/// One device as reported by the backend.
#[derive(Debug, Clone, PartialEq)]
pub struct BackendDevice {
    pub id: String,
    pub model: String,
    /// Device type name such as `keyboard` (see `icue_sdk::DeviceType::as_str`).
    pub device_type: String,
    pub leds: Vec<BackendLed>,
    /// The parts of the device in LED order (all channels, one after the
    /// other); empty when the device has none.
    pub parts: Vec<BackendPart>,
}

/// One light a device is divided into: the whole device, or one part of it.
struct UnitSpec {
    key: String,
    light_id: String,
    default_name: String,
    /// Kind of part; `None` for a whole device.
    part: Option<String>,
    leds: Vec<BackendLed>,
}

impl BackendDevice {
    /// The parts with a label that is unique within the device (`QL fan 2`,
    /// `Pump`), each with its LEDs. `None` when the device cannot be split:
    /// fewer than two parts, or the parts do not add up to the LED list.
    fn labelled_parts(&self) -> Option<Vec<(String, &'_ str, Vec<BackendLed>)>> {
        let total: usize = self.parts.iter().map(|p| p.led_count).sum();
        if self.parts.len() < 2
            || total != self.leds.len()
            || self.parts.iter().any(|p| p.led_count == 0)
        {
            return None;
        }
        // Parts are described in LED index order.
        let mut leds = self.leds.clone();
        leds.sort_by_key(|l| l.id);
        let mut rest = leds.as_slice();
        let mut seen: BTreeMap<&str, usize> = BTreeMap::new();
        let mut out = Vec::new();
        for part in &self.parts {
            let (mine, tail) = rest.split_at(part.led_count);
            rest = tail;
            let number = seen.entry(part.kind.as_str()).or_insert(0);
            *number += 1;
            let alone = self.parts.iter().filter(|p| p.kind == part.kind).count() == 1;
            let label = if alone {
                part.kind.clone()
            } else {
                format!("{} {}", part.kind, number)
            };
            out.push((label, part.kind.as_str(), mine.to_vec()));
        }
        Some(out)
    }

    /// The lights this device gets.
    fn unit_specs(&self, split: bool) -> Vec<UnitSpec> {
        let device_light = light_id_for_device(&self.model, &self.id);
        match self.labelled_parts().filter(|_| split) {
            Some(parts) => parts
                .into_iter()
                .map(|(label, kind, leds)| UnitSpec {
                    key: format!("{}#{}", self.id, slug(&label)),
                    light_id: format!("{device_light}_{}", slug(&label)),
                    default_name: format!("{} {label}", self.model),
                    part: Some(kind.to_string()),
                    leds,
                })
                .collect(),
            None => vec![UnitSpec {
                key: self.id.clone(),
                light_id: device_light,
                default_name: self.model.clone(),
                part: None,
                leds: self.leds.clone(),
            }],
        }
    }
}

/// The lighting hardware as the engine sees it. Implemented by the iCUE SDK
/// wrapper in `runtime.rs` and by a mock in the tests.
pub trait LightingBackend {
    /// Lists connected devices with their LEDs.
    fn devices(&mut self) -> Result<Vec<BackendDevice>, BackendError>;
    /// Called once before the first paint after the bridge was idle:
    /// `CorsairRequestControl` + `CorsairSetLayerPriority` above iCUE.
    fn take_control(&mut self) -> Result<(), BackendError>;
    /// Paints `colors[i]` on `led_ids[i]`. Alpha 0 shows the iCUE profile.
    fn paint(
        &mut self,
        device_id: &str,
        led_ids: &[u32],
        colors: &[Rgba],
    ) -> Result<(), BackendError>;
    /// Called after every LED was painted transparent: `CorsairReleaseControl`.
    fn release_control(&mut self) -> Result<(), BackendError>;
}

/// Where the engine publishes MQTT messages.
pub trait Publisher {
    fn publish(&mut self, topic: &str, payload: &str, retain: bool);
}

/// Everything the engine needs to know from the configuration.
#[derive(Debug, Clone, PartialEq)]
pub struct EngineConfig {
    pub topics: Topics,
    /// `None` = Home Assistant discovery disabled.
    pub discovery: Option<DiscoveryConfig>,
    /// Topic of the controller's birth message (`homeassistant/status`).
    pub birth_topic: Option<String>,
    pub fps: u32,
    /// Fade used when a command has no `transition`, in seconds.
    pub default_transition: f64,
    pub sunrise_secs: f64,
    pub notify_flashes: u32,
    pub excluded_ids: Vec<String>,
    pub excluded_types: Vec<String>,
    /// SDK ids of devices whose fans / strips each get their own light.
    pub split_ids: Vec<String>,
    /// Names set by the user, keyed by light key (the SDK device id, or
    /// `<device id>#<part>` for a part). Used instead of the model name.
    pub names: BTreeMap<String, String>,
    /// "Allow MQTT control".
    pub mqtt_control: bool,
    /// 1..=100.
    pub effect_speed: u8,
}

impl EngineConfig {
    fn is_excluded(&self, device: &BackendDevice) -> bool {
        self.excluded_ids
            .iter()
            .any(|id| id.eq_ignore_ascii_case(&device.id))
            || self
                .excluded_types
                .iter()
                .any(|t| t.eq_ignore_ascii_case(&device.device_type))
    }

    fn is_split(&self, device_id: &str) -> bool {
        self.split_ids
            .iter()
            .any(|id| id.eq_ignore_ascii_case(device_id))
    }

    /// The user's name for a light, or `default`.
    fn name_or(&self, key: &str, default: &str) -> String {
        self.names
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, name)| name.trim())
            .filter(|name| !name.is_empty())
            .unwrap_or(default)
            .to_string()
    }

    fn frame_interval(&self) -> Duration {
        Duration::from_secs_f64(1.0 / f64::from(self.fps.clamp(5, 60)))
    }
}

/// Inputs to the state machine.
#[derive(Debug, Clone, PartialEq)]
pub enum Input {
    /// A message from the broker.
    Mqtt {
        topic: String,
        payload: Vec<u8>,
    },
    MqttConnected,
    MqttDisconnected(String),
    /// The SDK session changed state.
    SdkSession(SessionState),
    /// A device was plugged in or removed.
    SdkDevicesChanged,
    /// The "Allow MQTT control" toggle (app window or tray).
    SetMqttControl(bool),
    /// The "Use iCUE profile" action (app window or tray).
    UseIcueProfile,
    /// A light command from the app window; treated exactly like MQTT.
    LightCommand {
        light_id: String,
        command: LightCommand,
    },
    /// Effect speed from the app window.
    SetEffectSpeed(u8),
    /// Include / exclude checkbox in the app window.
    SetDeviceIncluded {
        device_id: String,
        included: bool,
    },
    /// "One light per fan / strip" checkbox in the app window.
    SetDeviceSplit {
        device_id: String,
        split: bool,
    },
    /// A light was renamed in the app window; an empty name restores the
    /// default.
    SetLightName {
        key: String,
        name: String,
    },
    /// Settings were saved.
    Reconfigure(Box<EngineConfig>),
}

/// Who paints a light.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Icue,
    Off,
    On,
}

/// The commanded appearance of a light.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LightSettings {
    pub color: Rgb,
    pub brightness: u8,
    pub effect: Effect,
}

impl Default for LightSettings {
    fn default() -> Self {
        Self {
            color: Rgb::WHITE,
            brightness: 255,
            effect: Effect::Static,
        }
    }
}

impl LightSettings {
    fn merged(mut self, cmd: &LightCommand) -> Self {
        if let Some(c) = cmd.color {
            self.color = c;
        }
        if let Some(b) = cmd.brightness {
            self.brightness = b;
        }
        if let Some(e) = cmd.effect {
            self.effect = e;
        } else if cmd.color.is_some() && !self.effect.uses_color() {
            // A colour was picked while an effect with its own colours runs.
            self.effect = Effect::Static;
        }
        self
    }
}

/// Light state saved to disk for "restore on start".
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PersistedLight {
    pub mode: Mode,
    pub color: [u8; 3],
    pub brightness: u8,
    pub effect: String,
}

impl PersistedLight {
    fn new(mode: Mode, s: &LightSettings) -> Self {
        Self {
            mode,
            color: [s.color.r, s.color.g, s.color.b],
            brightness: s.brightness,
            effect: s.effect.name().to_string(),
        }
    }

    fn settings(&self) -> LightSettings {
        LightSettings {
            color: Rgb::new(self.color[0], self.color[1], self.color[2]),
            brightness: self.brightness,
            // A finished Notify has nothing to restore.
            effect: Effect::from_name(&self.effect)
                .filter(|e| *e != Effect::Notify)
                .unwrap_or_default(),
        }
    }
}

/// Everything "restore on start" needs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct PersistedState {
    pub group: Option<PersistedLight>,
    /// Keyed by light key: the SDK device id, or `<device id>#<part>`.
    pub devices: BTreeMap<String, PersistedLight>,
}

/// A light as shown in the app window.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LightView {
    /// `on` or `off`.
    pub state: &'static str,
    /// `mqtt` or `icue`.
    pub source: &'static str,
    pub color: [u8; 3],
    pub brightness: u8,
    pub effect: &'static str,
}

/// One fan or strip of a split device as shown in the app window.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PartView {
    /// Key for renaming.
    pub key: String,
    pub light_id: String,
    pub name: String,
    pub default_name: String,
    /// Kind of part, e.g. `QL fan`.
    pub kind: String,
    pub led_count: usize,
    pub light: LightView,
}

/// A device as shown in the app window.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DeviceView {
    pub id: String,
    pub light_id: String,
    pub model: String,
    /// Name sent to Home Assistant: the model unless the user set one.
    pub name: String,
    pub default_name: String,
    pub device_type: String,
    pub led_count: usize,
    pub included: bool,
    pub present: bool,
    pub light: LightView,
    /// How many fans / strips the device reports (0 = cannot be split).
    pub part_count: usize,
    /// Each part has its own light.
    pub split: bool,
    pub parts: Vec<PartView>,
}

/// Read-only picture of the bridge for the UI and the tray.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Snapshot {
    pub sdk_state: &'static str,
    pub sdk_connected: bool,
    pub mqtt_connected: bool,
    pub mqtt_error: Option<String>,
    pub mqtt_control: bool,
    /// `mqtt` or `icue`.
    pub source: &'static str,
    pub effect_speed: u8,
    pub last_error: Option<String>,
    pub group: LightView,
    pub devices: Vec<DeviceView>,
    pub effects: Vec<&'static str>,
}

#[derive(Debug, Clone, Copy)]
struct NotifyRun {
    started: Instant,
    color: Rgb,
    brightness: u8,
}

#[derive(Debug, Clone)]
struct Fade {
    from: Vec<Rgba>,
    started: Instant,
    secs: f64,
}

/// The whole-device light of a device that is split into parts. It has no
/// LEDs of its own: commands go to every part and its state sums them up.
#[derive(Debug, Clone)]
struct SplitDevice {
    id: String,
    light_id: String,
    model: String,
    mode: Mode,
    settings: LightSettings,
}

/// One light with LEDs: a whole device, or one part of a split device.
#[derive(Debug, Clone)]
struct DeviceState {
    /// SDK device id the LEDs are painted through.
    id: String,
    /// Unique key: `id`, or `<id>#<part>` for a part.
    key: String,
    light_id: String,
    /// Model of the SDK device.
    model: String,
    /// Name of this light unless the user set one.
    default_name: String,
    /// Kind of part (`QL fan`); `None` for a whole device.
    part: Option<String>,
    /// How many parts the SDK device reports (0 = cannot be split).
    device_parts: usize,
    device_type: String,
    led_ids: Vec<u32>,
    positions: Vec<f32>,
    present: bool,
    included: bool,
    mode: Mode,
    settings: LightSettings,
    effect_started: Instant,
    fade: Option<Fade>,
    notify: Option<NotifyRun>,
    /// What the SDK currently shows for this device (empty = unknown).
    last_frame: Vec<Rgba>,
    dirty: bool,
    /// The previous tick rendered an animation; one final frame is still owed.
    was_animating: bool,
}

impl DeviceState {
    /// Takes part in lighting: connected, included and has LEDs.
    fn usable(&self) -> bool {
        self.present && self.included && !self.led_ids.is_empty()
    }

    /// Gets a light entity: included and has LEDs (even while unplugged).
    fn has_light(&self) -> bool {
        self.included && !self.led_ids.is_empty()
    }

    fn params(&self, cfg: &EngineConfig) -> EffectParams {
        EffectParams {
            color: self.settings.color,
            brightness: self.settings.brightness,
            speed: speed_multiplier(cfg.effect_speed),
            sunrise_secs: cfg.sunrise_secs,
            notify_flashes: cfg.notify_flashes,
        }
    }

    fn notify_params(run: &NotifyRun, cfg: &EngineConfig) -> EffectParams {
        EffectParams {
            color: run.color,
            brightness: run.brightness,
            speed: speed_multiplier(cfg.effect_speed),
            sunrise_secs: cfg.sunrise_secs,
            notify_flashes: cfg.notify_flashes,
        }
    }

    fn notify_active(&self, cfg: &EngineConfig, now: Instant) -> bool {
        self.notify.as_ref().is_some_and(|run| {
            let p = Self::notify_params(run, cfg);
            secs_since(run.started, now) < finite_duration(Effect::Notify, &p).unwrap_or(0.0)
        })
    }

    fn fade_active(&self, now: Instant) -> bool {
        self.fade
            .as_ref()
            .is_some_and(|f| secs_since(f.started, now) < f.secs)
    }

    fn animating(&self, cfg: &EngineConfig, now: Instant) -> bool {
        self.fade_active(now)
            || self.notify_active(cfg, now)
            || (self.mode == Mode::On
                && is_animating(
                    self.settings.effect,
                    &self.params(cfg),
                    secs_since(self.effect_started, now),
                ))
    }

    /// The frame this device should show at `now`.
    fn frame(&self, cfg: &EngineConfig, now: Instant) -> Vec<Rgba> {
        let n = self.led_ids.len();
        let mut frame: Vec<Rgba> = match self.mode {
            Mode::Icue => vec![Rgba::TRANSPARENT; n],
            Mode::Off => vec![Rgba::opaque(Rgb::BLACK); n],
            Mode::On => {
                let mut rgb = vec![Rgb::BLACK; n];
                render(
                    self.settings.effect,
                    &self.params(cfg),
                    secs_since(self.effect_started, now),
                    &self.positions,
                    &mut rgb,
                );
                rgb.into_iter().map(Rgba::opaque).collect()
            }
        };
        if let Some(run) = &self.notify {
            let p = Self::notify_params(run, cfg);
            let level = notify_level(&p, secs_since(run.started, now));
            if level > 0.0 {
                let flash = Rgba::opaque(notify_color(&p));
                for led in &mut frame {
                    *led = led.lerp(flash, level);
                }
            }
        }
        if let Some(fade) = &self.fade {
            let progress = if fade.secs <= 0.0 {
                1.0
            } else {
                secs_since(fade.started, now) / fade.secs
            };
            if progress < 1.0 {
                for (i, led) in frame.iter_mut().enumerate() {
                    let from = fade.from.get(i).copied().unwrap_or(Rgba::TRANSPARENT);
                    *led = from.lerp(*led, progress);
                }
            }
        }
        frame
    }

    fn start_fade(&mut self, now: Instant, secs: f64) {
        if secs > 0.0 {
            let from = if self.last_frame.len() == self.led_ids.len() {
                self.last_frame.clone()
            } else {
                vec![Rgba::TRANSPARENT; self.led_ids.len()]
            };
            self.fade = Some(Fade {
                from,
                started: now,
                secs,
            });
        } else {
            self.fade = None;
        }
    }

    fn report(&self, cfg: &EngineConfig, now: Instant) -> LightReport {
        if let Some(run) = self
            .notify
            .as_ref()
            .filter(|_| self.notify_active(cfg, now))
        {
            return LightReport::Mqtt {
                color: run.color,
                brightness: run.brightness,
                effect: Effect::Notify,
            };
        }
        report_for(self.mode, &self.settings)
    }
}

fn report_for(mode: Mode, s: &LightSettings) -> LightReport {
    match mode {
        Mode::Icue => LightReport::Icue,
        Mode::Off => LightReport::Off {
            color: s.color,
            brightness: s.brightness,
            effect: s.effect,
        },
        Mode::On => LightReport::Mqtt {
            color: s.color,
            brightness: s.brightness,
            effect: s.effect,
        },
    }
}

fn view_for(report: &LightReport, fallback: &LightSettings) -> LightView {
    match *report {
        LightReport::Icue => LightView {
            state: "on",
            source: "icue",
            color: [fallback.color.r, fallback.color.g, fallback.color.b],
            brightness: fallback.brightness,
            effect: ICUE_PROFILE_EFFECT,
        },
        LightReport::Off {
            color,
            brightness,
            effect,
        } => LightView {
            state: "off",
            source: "mqtt",
            color: [color.r, color.g, color.b],
            brightness,
            effect: effect.name(),
        },
        LightReport::Mqtt {
            color,
            brightness,
            effect,
        } => LightView {
            state: "on",
            source: "mqtt",
            color: [color.r, color.g, color.b],
            brightness,
            effect: effect.name(),
        },
    }
}

fn secs_since(start: Instant, now: Instant) -> f64 {
    now.saturating_duration_since(start).as_secs_f64()
}

const RESCAN_DELAY: Duration = Duration::from_millis(400);
const RESCAN_RETRY: Duration = Duration::from_secs(2);

/// The state machine. See the module documentation.
pub struct Engine<B: LightingBackend, P: Publisher> {
    backend: B,
    publisher: P,
    cfg: EngineConfig,
    sdk_state: SessionState,
    mqtt_connected: bool,
    mqtt_error: Option<String>,
    last_error: Option<String>,
    devices: Vec<DeviceState>,
    splits: Vec<SplitDevice>,
    group_mode: Mode,
    group_settings: LightSettings,
    holding: bool,
    rescan_at: Option<Instant>,
    last_frame_at: Option<Instant>,
    restore: Option<PersistedState>,
    changed: bool,
    config_dirty: bool,
    state_dirty: bool,
}

impl<B: LightingBackend, P: Publisher> Engine<B, P> {
    /// Creates an idle engine: iCUE is in charge until the first command.
    pub fn new(backend: B, publisher: P, cfg: EngineConfig) -> Self {
        Self {
            backend,
            publisher,
            cfg,
            sdk_state: SessionState::Closed,
            mqtt_connected: false,
            mqtt_error: None,
            last_error: None,
            devices: Vec::new(),
            splits: Vec::new(),
            group_mode: Mode::Icue,
            group_settings: LightSettings::default(),
            holding: false,
            rescan_at: None,
            last_frame_at: None,
            restore: None,
            changed: true,
            config_dirty: false,
            state_dirty: false,
        }
    }

    /// Asks the engine to re-apply a saved state once devices are known
    /// ("restore on start").
    pub fn set_restore(&mut self, state: PersistedState) {
        self.restore = Some(state);
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }

    pub fn backend_mut(&mut self) -> &mut B {
        &mut self.backend
    }

    pub fn publisher(&self) -> &P {
        &self.publisher
    }

    pub fn publisher_mut(&mut self) -> &mut P {
        &mut self.publisher
    }

    pub fn config(&self) -> &EngineConfig {
        &self.cfg
    }

    /// Takes the engine apart, returning the backend and the publisher.
    pub fn into_parts(self) -> (B, P) {
        (self.backend, self.publisher)
    }

    fn sdk_connected(&self) -> bool {
        self.sdk_state == SessionState::Connected
    }

    /// True once after something changed that the UI should show.
    pub fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }

    /// True once after `mqtt_control`, `effect_speed` or the exclusions
    /// changed and the config file should be written.
    pub fn take_config_dirty(&mut self) -> bool {
        std::mem::take(&mut self.config_dirty)
    }

    /// True once after a light changed and the state file should be written.
    pub fn take_state_dirty(&mut self) -> bool {
        std::mem::take(&mut self.state_dirty)
    }

    /// Processes one input and paints whatever it changed.
    pub fn handle(&mut self, input: Input, now: Instant) {
        match input {
            Input::MqttConnected => {
                self.mqtt_connected = true;
                self.mqtt_error = None;
                self.changed = true;
                self.publish_all(now);
            }
            Input::MqttDisconnected(reason) => {
                if self.mqtt_connected || self.mqtt_error.as_deref() != Some(reason.as_str()) {
                    self.changed = true;
                }
                self.mqtt_connected = false;
                self.mqtt_error = Some(reason);
            }
            Input::Mqtt { topic, payload } => self.on_message(&topic, &payload, now),
            Input::SdkSession(state) => self.on_session(state, now),
            Input::SdkDevicesChanged => self.rescan_at = Some(now + RESCAN_DELAY),
            Input::SetMqttControl(allowed) => self.set_mqtt_control(allowed, now),
            Input::UseIcueProfile => self.use_icue_profile(now),
            Input::LightCommand { light_id, command } => {
                self.apply_light_command(&light_id, &command, now, "app")
            }
            Input::SetEffectSpeed(speed) => self.set_effect_speed(speed, now),
            Input::SetDeviceIncluded {
                device_id,
                included,
            } => self.set_device_included(&device_id, included, now),
            Input::SetDeviceSplit { device_id, split } => {
                self.set_device_split(&device_id, split, now)
            }
            Input::SetLightName { key, name } => self.set_light_name(&key, &name, now),
            Input::Reconfigure(cfg) => self.reconfigure(*cfg, now),
        }
        self.tick(now);
    }

    /// Renders a frame if anything is animating and runs delayed rescans.
    pub fn tick(&mut self, now: Instant) {
        if self.rescan_at.is_some_and(|at| at <= now) {
            self.rescan_at = None;
            self.rescan(now);
        }
        self.render_all(now);
    }

    /// When [`Engine::tick`] must be called next; `None` while idle, so the
    /// caller can block on its input queue without polling.
    pub fn next_deadline(&self, now: Instant) -> Option<Instant> {
        let mut next = self.rescan_at;
        let animating = self.sdk_connected()
            && self
                .devices
                .iter()
                .any(|d| d.usable() && (d.dirty || d.was_animating || d.animating(&self.cfg, now)));
        if animating {
            let frame = self
                .last_frame_at
                .map_or(now, |t| t + self.cfg.frame_interval());
            next = Some(next.map_or(frame, |n| n.min(frame)));
        }
        next
    }

    fn on_message(&mut self, topic: &str, payload: &[u8], now: Instant) {
        if self.cfg.birth_topic.as_deref() == Some(topic) {
            if String::from_utf8_lossy(payload).trim() == BIRTH_PAYLOAD {
                tracing::info!(
                    "MQTT controller birth message received; publishing discovery and state"
                );
                self.publish_all(now);
            }
            return;
        }
        match self.cfg.topics.parse(topic) {
            Some(Incoming::LightSet(light_id)) => match parse_light_command(payload) {
                Ok(cmd) => self.apply_light_command(&light_id, &cmd, now, "MQTT"),
                Err(err) => {
                    tracing::warn!("ignoring MQTT command on {topic}: {err}");
                }
            },
            Some(Incoming::EffectSpeedSet) => match parse_effect_speed(payload) {
                Some(speed) if self.cfg.mqtt_control => self.set_effect_speed(speed, now),
                Some(_) => {
                    tracing::info!("MQTT control is off; ignoring effect speed command");
                    self.publish_bridge_state();
                }
                None => tracing::warn!("ignoring effect speed command: not a number"),
            },
            Some(Incoming::UseIcueProfile) => {
                tracing::info!("\"Use iCUE profile\" requested over MQTT");
                self.use_icue_profile(now);
            }
            None => {}
        }
    }

    fn on_session(&mut self, state: SessionState, now: Instant) {
        let was_connected = self.sdk_connected();
        // While iCUE is away the SDK alternates between "connecting" and a
        // failure state every few seconds. Keep reporting the failure so
        // controllers do not log a state change on every retry.
        let failing = matches!(
            self.sdk_state,
            SessionState::Timeout | SessionState::ConnectionRefused | SessionState::ConnectionLost
        );
        if state == self.sdk_state || (state == SessionState::Connecting && failing) {
            return;
        }
        self.sdk_state = state;
        self.changed = true;
        if self.sdk_connected() {
            tracing::info!("iCUE SDK session connected");
            // iCUE forgot everything this client painted.
            self.holding = false;
            for d in &mut self.devices {
                d.last_frame.clear();
                d.fade = None;
                d.dirty = d.mode != Mode::Icue;
            }
            self.rescan(now);
            // The device list can still be filling right after the connect.
            self.rescan_at = Some(now + RESCAN_DELAY);
        } else if was_connected {
            tracing::warn!("iCUE SDK session lost ({})", state.as_str());
            self.holding = false;
            for d in &mut self.devices {
                d.last_frame.clear();
                d.fade = None;
            }
        }
        self.publish_bridge_state();
        self.publish_light_states(now);
    }

    fn set_mqtt_control(&mut self, allowed: bool, now: Instant) {
        if self.cfg.mqtt_control == allowed {
            return;
        }
        self.cfg.mqtt_control = allowed;
        self.config_dirty = true;
        self.changed = true;
        if allowed {
            // Nothing changes on the hardware until the next command.
            tracing::info!("MQTT control allowed");
        } else {
            tracing::info!("MQTT control disabled; lighting handed back to iCUE");
            self.all_to_icue(now);
        }
        self.publish_bridge_state();
        self.publish_light_states(now);
    }

    fn use_icue_profile(&mut self, now: Instant) {
        tracing::info!("using the iCUE profile; SDK layer released");
        self.all_to_icue(now);
        self.changed = true;
        self.publish_bridge_state();
        self.publish_light_states(now);
    }

    fn all_to_icue(&mut self, _now: Instant) {
        self.group_mode = Mode::Icue;
        for s in &mut self.splits {
            s.mode = Mode::Icue;
        }
        for d in &mut self.devices {
            if d.mode != Mode::Icue || d.notify.is_some() || d.fade.is_some() {
                d.dirty = true;
            }
            d.mode = Mode::Icue;
            d.notify = None;
            d.fade = None;
        }
        self.state_dirty = true;
    }

    fn set_effect_speed(&mut self, speed: u8, _now: Instant) {
        let speed = speed.clamp(1, 100);
        if self.cfg.effect_speed != speed {
            self.cfg.effect_speed = speed;
            self.config_dirty = true;
            self.changed = true;
        }
        self.publish_bridge_state();
    }

    fn set_device_included(&mut self, device_id: &str, included: bool, now: Instant) {
        let listed = self
            .cfg
            .excluded_ids
            .iter()
            .any(|id| id.eq_ignore_ascii_case(device_id));
        if included && listed {
            self.cfg
                .excluded_ids
                .retain(|id| !id.eq_ignore_ascii_case(device_id));
        } else if !included && !listed {
            self.cfg.excluded_ids.push(device_id.to_string());
        }
        self.config_dirty = true;
        self.changed = true;
        self.apply_exclusions(now);
        self.publish_all(now);
    }

    fn set_device_split(&mut self, device_id: &str, split: bool, now: Instant) {
        let listed = self.cfg.is_split(device_id);
        if split == listed {
            return;
        }
        if split {
            self.cfg.split_ids.push(device_id.to_string());
        } else {
            self.cfg
                .split_ids
                .retain(|id| !id.eq_ignore_ascii_case(device_id));
        }
        tracing::info!(
            "device {device_id}: {}",
            if split {
                "one light per part"
            } else {
                "one light for the whole device"
            }
        );
        self.config_dirty = true;
        self.changed = true;
        self.rescan(now);
        self.publish_all(now);
    }

    fn set_light_name(&mut self, key: &str, name: &str, now: Instant) {
        let name = name.trim();
        self.cfg.names.retain(|k, _| !k.eq_ignore_ascii_case(key));
        if !name.is_empty() {
            self.cfg.names.insert(key.to_string(), name.to_string());
        }
        self.config_dirty = true;
        self.changed = true;
        self.publish_all(now);
    }

    /// Clears the retained topics and the discovery entry of a light that no
    /// longer exists.
    fn forget_light(&mut self, light_id: &str) {
        if !self.mqtt_connected {
            return;
        }
        let t = &self.cfg.topics;
        self.publisher.publish(&t.light_state(light_id), "", true);
        self.publisher
            .publish(&t.light_availability(light_id), "", true);
        if let Some(disc) = &self.cfg.discovery {
            let msg = remove_device_light_message(disc, light_id);
            self.publisher.publish(&msg.topic, "", true);
        }
    }

    /// Recomputes `included` for every device; devices that just became
    /// excluded are handed back to iCUE, newly included ones follow the group.
    fn apply_exclusions(&mut self, _now: Instant) {
        let connected = self.sdk_connected();
        for d in &mut self.devices {
            let probe = BackendDevice {
                id: d.id.clone(),
                model: String::new(),
                device_type: d.device_type.clone(),
                leds: Vec::new(),
                parts: Vec::new(),
            };
            let included = !self.cfg.is_excluded(&probe);
            if included == d.included {
                continue;
            }
            d.included = included;
            d.fade = None;
            d.notify = None;
            if included {
                d.mode = self.group_mode;
                d.settings = self.group_settings;
                d.dirty = d.mode != Mode::Icue;
            } else {
                let painted = d.last_frame.iter().any(|c| c.a != 0);
                d.mode = Mode::Icue;
                if painted && connected && d.present {
                    let clear = vec![Rgba::TRANSPARENT; d.led_ids.len()];
                    if let Err(err) = self.backend.paint(&d.id, &d.led_ids, &clear) {
                        tracing::warn!("could not hand {} back to iCUE: {err}", d.model);
                    }
                }
                d.last_frame.clear();
                d.dirty = false;
                if self.mqtt_connected {
                    // Clear the retained topics of the removed light.
                    let t = &self.cfg.topics;
                    self.publisher
                        .publish(&t.light_state(&d.light_id), "", true);
                    self.publisher
                        .publish(&t.light_availability(&d.light_id), "", true);
                }
            }
        }
        // The whole-device light of a split device goes with its parts.
        if self.mqtt_connected {
            for s in &self.splits {
                if !self.devices.iter().any(|d| d.id == s.id && d.included) {
                    let t = &self.cfg.topics;
                    self.publisher
                        .publish(&t.light_state(&s.light_id), "", true);
                    self.publisher
                        .publish(&t.light_availability(&s.light_id), "", true);
                }
            }
        }
    }

    fn reconfigure(&mut self, new: EngineConfig, now: Instant) {
        let old = std::mem::replace(&mut self.cfg, new);
        let identity_changed = old.discovery != self.cfg.discovery || old.topics != self.cfg.topics;
        if self.mqtt_connected && identity_changed {
            if let Some(disc) = &old.discovery {
                for msg in icue_ha::remove_bridge_messages(disc, &old.topics) {
                    self.publisher.publish(&msg.topic, "", true);
                }
                let lights = self
                    .devices
                    .iter()
                    .map(|d| &d.light_id)
                    .chain(self.splits.iter().map(|s| &s.light_id));
                for light_id in lights {
                    let msg = remove_device_light_message(disc, light_id);
                    self.publisher.publish(&msg.topic, "", true);
                }
            }
            if old.topics != self.cfg.topics {
                for topic in retained_topics(&old.topics, &self.devices, &self.splits) {
                    self.publisher.publish(&topic, "", true);
                }
            }
        }
        if old.mqtt_control && !self.cfg.mqtt_control {
            self.all_to_icue(now);
        }
        self.apply_exclusions(now);
        if old.split_ids != self.cfg.split_ids {
            self.rescan(now);
        }
        self.changed = true;
        self.publish_all(now);
    }

    fn apply_light_command(
        &mut self,
        light_id: &str,
        cmd: &LightCommand,
        now: Instant,
        origin: &str,
    ) {
        if !self.cfg.mqtt_control {
            tracing::info!(
                "MQTT control is off; ignoring {origin} command for light \"{light_id}\""
            );
            self.publish_light_states(now);
            return;
        }
        if !self.sdk_connected() {
            tracing::warn!(
                "iCUE is not connected; ignoring {origin} command for light \"{light_id}\""
            );
            self.publish_light_states(now);
            return;
        }
        let is_group = light_id == GROUP_LIGHT_ID;
        // The whole-device light of a split device addresses all its parts.
        let split_id = self
            .splits
            .iter()
            .find(|s| s.light_id == light_id)
            .map(|s| s.id.clone());
        let targets = |d: &DeviceState| {
            is_group || d.light_id == light_id || split_id.as_deref() == Some(d.id.as_str())
        };
        if !self.devices.iter().any(|d| d.usable() && targets(d)) && !is_group {
            tracing::warn!("ignoring {origin} command for unknown light \"{light_id}\"");
            return;
        }
        tracing::info!(
            "{origin} command for \"{light_id}\": state={:?} color={:?} brightness={:?} effect={:?} transition={:?}",
            cmd.state.map(|on| if on { "ON" } else { "OFF" }),
            cmd.color.map(|c| (c.r, c.g, c.b)),
            cmd.brightness,
            cmd.effect.map(Effect::name),
            cmd.transition
        );
        let default_fade = self.cfg.default_transition;
        // Selecting the "iCUE profile" pseudo effect hands the light back.
        let to_icue = cmd.use_icue_profile && cmd.state != Some(false);
        let target_mode = if cmd.state == Some(false) {
            Mode::Off
        } else if to_icue {
            Mode::Icue
        } else {
            Mode::On
        };
        if is_group && cmd.effect != Some(Effect::Notify) {
            if !to_icue {
                self.group_settings = self.group_settings.merged(cmd);
            }
            self.group_mode = target_mode;
        }
        if cmd.effect != Some(Effect::Notify) {
            for s in &mut self.splits {
                if is_group || s.light_id == light_id {
                    if !to_icue {
                        s.settings = s.settings.merged(cmd);
                    }
                    s.mode = target_mode;
                }
            }
        }
        for d in &mut self.devices {
            if !d.usable() || !targets(d) {
                continue;
            }
            if cmd.effect == Some(Effect::Notify) {
                // Flash on top of the current state, then return to it.
                d.notify = Some(NotifyRun {
                    started: now,
                    color: cmd.color.unwrap_or(d.settings.color),
                    brightness: cmd.brightness.unwrap_or(d.settings.brightness),
                });
                d.dirty = true;
                continue;
            }
            let settings = if to_icue {
                d.settings
            } else {
                d.settings.merged(cmd)
            };
            let mode = target_mode;
            if mode == d.mode && settings == d.settings && cmd.effect.is_none() {
                continue;
            }
            d.start_fade(now, cmd.transition.unwrap_or(default_fade));
            if cmd.effect.is_some() || d.mode != Mode::On {
                d.effect_started = now;
            }
            d.mode = mode;
            d.settings = settings;
            d.dirty = true;
        }
        self.sync_group();
        self.changed = true;
        self.state_dirty = true;
        self.publish_bridge_state();
        self.publish_light_states(now);
    }

    /// When all lit devices agree, the group light shows their settings.
    fn sync_group(&mut self) {
        let mut on = self
            .devices
            .iter()
            .filter(|d| d.usable() && d.mode == Mode::On);
        if let Some(first) = on.next() {
            if on.all(|d| d.settings == first.settings) {
                self.group_settings = first.settings;
            }
        }
        for s in &mut self.splits {
            let mut on = self
                .devices
                .iter()
                .filter(|d| d.id == s.id && d.usable() && d.mode == Mode::On);
            if let Some(first) = on.next() {
                if on.all(|d| d.settings == first.settings) {
                    s.settings = first.settings;
                }
            }
        }
    }

    fn rescan(&mut self, now: Instant) {
        if !self.sdk_connected() {
            return;
        }
        let listed = match self.backend.devices() {
            Ok(list) => list,
            Err(err) => {
                tracing::warn!("could not list iCUE devices: {err}");
                self.last_error = Some(format!("Listing iCUE devices failed: {err}"));
                self.changed = true;
                // iCUE can answer "not connected" for a moment right after the
                // session came up; try again shortly.
                self.rescan_at = Some(now + RESCAN_RETRY);
                return;
            }
        };
        let mut changed = false;
        for d in &mut self.devices {
            let still = listed.iter().any(|l| l.id == d.id);
            if d.present && !still {
                tracing::info!("device removed: {}", d.default_name);
                d.present = false;
                d.last_frame.clear();
                d.fade = None;
                changed = true;
            }
        }
        for l in listed {
            let part_count = l.labelled_parts().map_or(0, |p| p.len());
            let split = part_count > 0 && self.cfg.is_split(&l.id);
            let specs = l.unit_specs(split);
            let known = self.devices.iter().filter(|d| d.id == l.id).count();
            let same_layout = known == specs.len()
                && specs
                    .iter()
                    .all(|s| self.devices.iter().any(|d| d.key == s.key));
            if same_layout {
                for spec in specs {
                    let led_ids: Vec<u32> = spec.leds.iter().map(|led| led.id).collect();
                    let Some(d) = self.devices.iter_mut().find(|d| d.key == spec.key) else {
                        continue;
                    };
                    d.device_parts = part_count;
                    if !d.present || d.led_ids != led_ids {
                        if !d.present {
                            tracing::info!("device connected again: {}", d.default_name);
                        }
                        d.present = true;
                        d.positions = positions_of(&spec.leds);
                        d.led_ids = led_ids;
                        d.last_frame.clear();
                        d.dirty = d.mode != Mode::Icue;
                        changed = true;
                    }
                }
                continue;
            }
            // New device, or its division into lights changed.
            let (old, rest): (Vec<DeviceState>, Vec<DeviceState>) =
                std::mem::take(&mut self.devices)
                    .into_iter()
                    .partition(|d| d.id == l.id);
            self.devices = rest;
            let included = !self.cfg.is_excluded(&l);
            let device_light = light_id_for_device(&l.model, &l.id);
            let template = match old.first() {
                Some(first) => (first.mode, first.settings),
                None if included => (self.group_mode, self.group_settings),
                None => (Mode::Icue, self.group_settings),
            };
            for gone in old.iter().filter(|o| {
                o.light_id != device_light && !specs.iter().any(|s| s.light_id == o.light_id)
            }) {
                self.forget_light(&gone.light_id);
            }
            self.splits.retain(|s| s.id != l.id);
            if split {
                self.splits.push(SplitDevice {
                    id: l.id.clone(),
                    light_id: device_light,
                    model: l.model.clone(),
                    mode: template.0,
                    settings: template.1,
                });
            }
            tracing::info!(
                "device {}: {} ({}, {} LEDs{}{})",
                if old.is_empty() {
                    "found"
                } else {
                    "divided anew"
                },
                l.model,
                l.device_type,
                l.leds.len(),
                if split {
                    format!(", {} lights", specs.len())
                } else {
                    String::new()
                },
                if included { "" } else { ", excluded" }
            );
            for spec in specs {
                let (mode, settings) = old
                    .iter()
                    .find(|o| o.key == spec.key)
                    .map_or(template, |o| (o.mode, o.settings));
                self.devices.push(DeviceState {
                    id: l.id.clone(),
                    key: spec.key,
                    light_id: spec.light_id,
                    model: l.model.clone(),
                    default_name: spec.default_name,
                    part: spec.part,
                    device_parts: part_count,
                    device_type: l.device_type.clone(),
                    led_ids: spec.leds.iter().map(|led| led.id).collect(),
                    positions: positions_of(&spec.leds),
                    present: true,
                    included,
                    mode,
                    settings,
                    effect_started: now,
                    fade: None,
                    notify: None,
                    last_frame: Vec::new(),
                    // After a new division the LEDs may still show what the
                    // previous lights painted; repaint them in any case.
                    dirty: mode != Mode::Icue || !old.is_empty(),
                    was_animating: false,
                });
            }
            changed = true;
        }
        if let Some(saved) = self.restore.take() {
            if self.devices.is_empty() {
                self.restore = Some(saved); // wait for the first devices
            } else if self.cfg.mqtt_control {
                self.apply_restore(&saved, now);
                changed = true;
            }
        }
        if changed {
            self.changed = true;
            self.publish_all(now);
        }
    }

    fn apply_restore(&mut self, saved: &PersistedState, now: Instant) {
        tracing::info!("restoring the last MQTT lighting state");
        if let Some(group) = &saved.group {
            self.group_mode = group.mode;
            self.group_settings = group.settings();
        }
        for d in &mut self.devices {
            if !d.included {
                continue;
            }
            if let Some(light) = saved.devices.get(&d.key) {
                d.mode = light.mode;
                d.settings = light.settings();
                d.effect_started = now;
                d.dirty = d.mode != Mode::Icue;
            }
        }
        for s in &mut self.splits {
            if let Some(first) = self.devices.iter().find(|d| d.id == s.id) {
                s.mode = first.mode;
                s.settings = first.settings;
            }
        }
    }

    fn render_all(&mut self, now: Instant) {
        if !self.sdk_connected() {
            return;
        }
        let cfg = &self.cfg;
        let wants_hold = self.devices.iter().any(|d| {
            d.usable() && (d.mode != Mode::Icue || d.notify_active(cfg, now) || d.fade_active(now))
        });
        if wants_hold && !self.holding {
            match self.backend.take_control() {
                Ok(()) => {
                    self.holding = true;
                    tracing::info!("painting on the SDK layer above iCUE");
                }
                Err(err) => {
                    tracing::warn!("could not take SDK control: {err}");
                    self.last_error = Some(format!("Taking SDK control failed: {err}"));
                    self.changed = true;
                    return;
                }
            }
        }
        let mut notify_ended = false;
        for d in &mut self.devices {
            if !d.usable() {
                continue;
            }
            if d.notify.is_some() && !d.notify_active(cfg, now) {
                d.notify = None;
                d.dirty = true;
                notify_ended = true;
            }
            if d.fade.is_some() && !d.fade_active(now) {
                d.fade = None;
                d.dirty = true;
            }
            let animating = d.animating(cfg, now);
            if !(d.dirty || animating || d.was_animating) {
                continue;
            }
            d.was_animating = animating;
            let frame = d.frame(cfg, now);
            if frame != d.last_frame {
                match self.backend.paint(&d.id, &d.led_ids, &frame) {
                    Ok(()) => {
                        d.last_frame = frame;
                    }
                    Err(BackendError::DeviceNotFound) => {
                        // The device is gone; a rescan will confirm it.
                        self.rescan_at.get_or_insert(now + RESCAN_DELAY);
                    }
                    Err(err) => {
                        let text = format!("Painting {} failed: {err}", d.default_name);
                        if self.last_error.as_deref() != Some(text.as_str()) {
                            tracing::warn!("{text}");
                            self.last_error = Some(text);
                            self.changed = true;
                        }
                    }
                }
            }
            d.dirty = false;
        }
        // Advance the frame clock on every pass, painted or not: slow effects
        // (Sunrise) often render the same frame twice, and the next deadline
        // must still move forward or the engine thread would spin.
        self.last_frame_at = Some(now);
        if !wants_hold && self.holding {
            self.holding = false;
            match self.backend.release_control() {
                Ok(()) => tracing::info!("SDK control released; iCUE profile is visible"),
                Err(err) => tracing::warn!("CorsairReleaseControl failed: {err}"),
            }
        }
        if notify_ended {
            self.changed = true;
            self.publish_light_states(now);
        }
    }

    /// Hands everything back to iCUE. Call before the process exits.
    pub fn shutdown(&mut self) {
        if self.sdk_connected() {
            for d in &mut self.devices {
                if d.present && d.last_frame.iter().any(|c| c.a != 0) {
                    let clear = vec![Rgba::TRANSPARENT; d.led_ids.len()];
                    if let Err(err) = self.backend.paint(&d.id, &d.led_ids, &clear) {
                        tracing::warn!("could not clear {} on shutdown: {err}", d.model);
                    }
                }
                d.last_frame.clear();
            }
            if let Err(err) = self.backend.release_control() {
                tracing::debug!("release on shutdown: {err}");
            }
        }
        self.holding = false;
        tracing::info!("SDK control released on shutdown");
    }

    fn source(&self) -> &'static str {
        if self
            .devices
            .iter()
            .any(|d| d.usable() && d.mode != Mode::Icue)
        {
            "mqtt"
        } else {
            "icue"
        }
    }

    fn group_report(&self, now: Instant) -> LightReport {
        let usable: Vec<&DeviceState> = self.devices.iter().filter(|d| d.usable()).collect();
        self.combined_report(&usable, self.group_mode, &self.group_settings, now)
    }

    /// State of the whole-device light of a split device.
    fn split_report(&self, split: &SplitDevice, now: Instant) -> LightReport {
        let usable: Vec<&DeviceState> = self
            .devices
            .iter()
            .filter(|d| d.id == split.id && d.usable())
            .collect();
        self.combined_report(&usable, split.mode, &split.settings, now)
    }

    /// One state for several lights: ON when any is lit or shows the iCUE
    /// profile, OFF only when all are dark.
    fn combined_report(
        &self,
        usable: &[&DeviceState],
        mode: Mode,
        settings: &LightSettings,
        now: Instant,
    ) -> LightReport {
        if usable.is_empty() {
            return report_for(mode, settings);
        }
        if let Some(run) = usable
            .iter()
            .filter(|d| d.notify_active(&self.cfg, now))
            .find_map(|d| d.notify.as_ref())
        {
            if usable.iter().all(|d| d.notify_active(&self.cfg, now)) {
                return LightReport::Mqtt {
                    color: run.color,
                    brightness: run.brightness,
                    effect: Effect::Notify,
                };
            }
        }
        if usable.iter().all(|d| d.mode == Mode::Icue) {
            LightReport::Icue
        } else if usable.iter().all(|d| d.mode == Mode::Off) {
            report_for(Mode::Off, settings)
        } else if usable.iter().any(|d| d.mode == Mode::On) {
            report_for(Mode::On, settings)
        } else {
            // A mix of dark devices and devices showing the iCUE profile.
            LightReport::Icue
        }
    }

    fn publish_bridge_state(&mut self) {
        if !self.mqtt_connected {
            return;
        }
        let t = &self.cfg.topics;
        let control = if self.cfg.mqtt_control { "ON" } else { "OFF" };
        let source = if self
            .devices
            .iter()
            .any(|d| d.usable() && d.mode != Mode::Icue)
        {
            "mqtt"
        } else {
            "icue"
        };
        let count = if self.sdk_connected() {
            // Parts of a split device count as one device.
            let mut ids: Vec<&str> = self
                .devices
                .iter()
                .filter(|d| d.present)
                .map(|d| d.id.as_str())
                .collect();
            ids.sort_unstable();
            ids.dedup();
            ids.len()
        } else {
            0
        };
        self.publisher.publish(&t.mqtt_control(), control, true);
        self.publisher.publish(&t.source(), source, true);
        self.publisher.publish(
            &t.effect_speed_state(),
            &self.cfg.effect_speed.to_string(),
            true,
        );
        self.publisher
            .publish(&t.sdk_state(), self.sdk_state.as_str(), true);
        self.publisher
            .publish(&t.device_count(), &count.to_string(), true);
    }

    fn publish_light_states(&mut self, now: Instant) {
        if !self.mqtt_connected {
            return;
        }
        let connected = self.sdk_connected();
        let online = |up: bool| if up { PAYLOAD_ONLINE } else { PAYLOAD_OFFLINE };
        let group = light_state_json(&self.group_report(now));
        let t = &self.cfg.topics;
        self.publisher.publish(
            &t.light_availability(GROUP_LIGHT_ID),
            online(connected),
            true,
        );
        self.publisher
            .publish(&t.light_state(GROUP_LIGHT_ID), &group, true);
        for d in &self.devices {
            if !d.has_light() {
                continue;
            }
            self.publisher.publish(
                &t.light_availability(&d.light_id),
                online(connected && d.present),
                true,
            );
            self.publisher.publish(
                &t.light_state(&d.light_id),
                &light_state_json(&d.report(&self.cfg, now)),
                true,
            );
        }
        for s in &self.splits {
            let parts = || self.devices.iter().filter(|d| d.id == s.id);
            if !parts().any(|d| d.has_light()) {
                continue;
            }
            self.publisher.publish(
                &t.light_availability(&s.light_id),
                online(connected && parts().any(|d| d.present)),
                true,
            );
            self.publisher.publish(
                &t.light_state(&s.light_id),
                &light_state_json(&self.split_report(s, now)),
                true,
            );
        }
    }

    /// Publishes availability, discovery (if enabled) and every state. Used
    /// after (re)connecting to the broker, on the controller's birth message
    /// and when the device list changes.
    fn publish_all(&mut self, now: Instant) {
        if !self.mqtt_connected {
            return;
        }
        if let Some(disc) = &self.cfg.discovery {
            for msg in bridge_messages(disc, &self.cfg.topics) {
                self.publisher.publish(&msg.topic, &msg.payload, true);
            }
            for d in &self.devices {
                if d.has_light() {
                    let msg = device_light_message(
                        disc,
                        &self.cfg.topics,
                        &DeviceLight {
                            light_id: d.light_id.clone(),
                            sdk_device_id: d.key.clone(),
                            name: self.cfg.name_or(&d.key, &d.default_name),
                            model: d.part.clone().unwrap_or_else(|| d.model.clone()),
                            device_type: d.device_type.clone(),
                            parent: d.part.is_some().then(|| d.id.clone()),
                        },
                    );
                    self.publisher.publish(&msg.topic, &msg.payload, true);
                } else {
                    let msg = remove_device_light_message(disc, &d.light_id);
                    self.publisher.publish(&msg.topic, "", true);
                }
            }
            // The whole-device light of each split device; its parts hang
            // below it in Home Assistant.
            for s in &self.splits {
                let mut parts = self.devices.iter().filter(|d| d.id == s.id);
                let msg = match parts.find(|d| d.has_light()) {
                    Some(first) => device_light_message(
                        disc,
                        &self.cfg.topics,
                        &DeviceLight {
                            light_id: s.light_id.clone(),
                            sdk_device_id: s.id.clone(),
                            name: self.cfg.name_or(&s.id, &s.model),
                            model: s.model.clone(),
                            device_type: first.device_type.clone(),
                            parent: None,
                        },
                    ),
                    None => remove_device_light_message(disc, &s.light_id),
                };
                self.publisher.publish(&msg.topic, &msg.payload, true);
            }
        }
        self.publisher
            .publish(&self.cfg.topics.status(), PAYLOAD_ONLINE, true);
        self.publish_bridge_state();
        self.publish_light_states(now);
    }

    /// The state to save for "restore on start".
    pub fn persisted_state(&self) -> PersistedState {
        PersistedState {
            group: Some(PersistedLight::new(self.group_mode, &self.group_settings)),
            devices: self
                .devices
                .iter()
                .filter(|d| d.has_light())
                .map(|d| (d.key.clone(), PersistedLight::new(d.mode, &d.settings)))
                .collect(),
        }
    }

    /// Records an error from outside the engine (e.g. the SDK DLL is missing)
    /// so the UI can show it.
    pub fn set_last_error(&mut self, error: Option<String>) {
        if self.last_error != error {
            self.last_error = error;
            self.changed = true;
        }
    }

    /// One entry per SDK device; a split device lists its parts.
    fn device_views(&self, now: Instant) -> Vec<DeviceView> {
        let mut out: Vec<DeviceView> = Vec::new();
        for d in &self.devices {
            let light = view_for(&d.report(&self.cfg, now), &d.settings);
            if d.part.is_none() {
                out.push(DeviceView {
                    id: d.id.clone(),
                    light_id: d.light_id.clone(),
                    model: d.model.clone(),
                    name: self.cfg.name_or(&d.key, &d.default_name),
                    default_name: d.default_name.clone(),
                    device_type: d.device_type.clone(),
                    led_count: d.led_ids.len(),
                    included: d.included,
                    present: d.present,
                    light,
                    part_count: d.device_parts,
                    split: false,
                    parts: Vec::new(),
                });
                continue;
            }
            if !out.iter().any(|v| v.id == d.id) {
                let split = self.splits.iter().find(|s| s.id == d.id);
                out.push(DeviceView {
                    id: d.id.clone(),
                    light_id: split.map_or_else(String::new, |s| s.light_id.clone()),
                    model: d.model.clone(),
                    name: self.cfg.name_or(&d.id, &d.model),
                    default_name: d.model.clone(),
                    device_type: d.device_type.clone(),
                    led_count: 0,
                    included: d.included,
                    present: false,
                    light: split.map_or_else(
                        || light.clone(),
                        |s| view_for(&self.split_report(s, now), &s.settings),
                    ),
                    part_count: d.device_parts,
                    split: true,
                    parts: Vec::new(),
                });
            }
            if let Some(view) = out.iter_mut().find(|v| v.id == d.id) {
                view.led_count += d.led_ids.len();
                view.present |= d.present;
                view.parts.push(PartView {
                    key: d.key.clone(),
                    light_id: d.light_id.clone(),
                    name: self.cfg.name_or(&d.key, &d.default_name),
                    default_name: d.default_name.clone(),
                    kind: d.part.clone().unwrap_or_default(),
                    led_count: d.led_ids.len(),
                    light,
                });
            }
        }
        out
    }

    /// Read-only picture for the UI.
    pub fn snapshot(&self, now: Instant) -> Snapshot {
        Snapshot {
            sdk_state: self.sdk_state.as_str(),
            sdk_connected: self.sdk_connected(),
            mqtt_connected: self.mqtt_connected,
            mqtt_error: self.mqtt_error.clone(),
            mqtt_control: self.cfg.mqtt_control,
            source: self.source(),
            effect_speed: self.cfg.effect_speed,
            last_error: self.last_error.clone(),
            group: view_for(&self.group_report(now), &self.group_settings),
            devices: self.device_views(now),
            effects: Effect::ALL
                .iter()
                .map(|e| e.name())
                .chain([ICUE_PROFILE_EFFECT])
                .collect(),
        }
    }
}

fn positions_of(leds: &[BackendLed]) -> Vec<f32> {
    normalize_positions(&leds.iter().map(|led| (led.x, led.y)).collect::<Vec<_>>())
}

/// Retained topics below a base topic, for cleaning up after the base topic
/// was changed in the settings.
fn retained_topics(t: &Topics, devices: &[DeviceState], splits: &[SplitDevice]) -> Vec<String> {
    let mut out = vec![
        t.status(),
        t.mqtt_control(),
        t.source(),
        t.effect_speed_state(),
        t.sdk_state(),
        t.device_count(),
        t.light_state(GROUP_LIGHT_ID),
        t.light_availability(GROUP_LIGHT_ID),
    ];
    let lights = devices
        .iter()
        .map(|d| &d.light_id)
        .chain(splits.iter().map(|s| &s.light_id));
    for light_id in lights {
        out.push(t.light_state(light_id));
        out.push(t.light_availability(light_id));
    }
    out
}
