//! Wires the state machine to the real iCUE SDK and the real broker.
//!
//! One thread owns the [`Engine`]. Everything else (SDK callbacks, the MQTT
//! thread, the UI) only sends messages to it. The thread sleeps on its queue
//! and wakes up for frames only while something is animating.

use std::path::PathBuf;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use icue_effects::Rgba;
use icue_mqtt::{MqttEvent, MqttLink};
use icue_sdk::{AccessLevel, LedColor, Sdk, SdkError, SdkEvent, SessionState};

use crate::config::Config;
use crate::credentials::resolve_password;
use crate::engine::{
    BackendDevice, BackendError, BackendLed, BackendPart, Engine, Input, LightingBackend,
    PersistedState, Publisher, Snapshot,
};

const SDK_RETRY: Duration = Duration::from_secs(10);
const STATE_SAVE_DELAY: Duration = Duration::from_secs(2);
const HEARTBEAT: Duration = Duration::from_secs(15 * 60);

impl From<SdkError> for BackendError {
    fn from(err: SdkError) -> Self {
        match err {
            SdkError::NotConnected => BackendError::NotConnected,
            SdkError::DeviceNotFound => BackendError::DeviceNotFound,
            other => BackendError::Other(other.to_string()),
        }
    }
}

/// [`LightingBackend`] on top of the iCUE SDK.
pub struct SdkBackend {
    sdk: Option<Sdk>,
    layer_priority: u8,
    buffer: Vec<LedColor>,
}

impl SdkBackend {
    fn sdk(&self) -> Result<&Sdk, BackendError> {
        self.sdk.as_ref().ok_or(BackendError::NotConnected)
    }
}

impl LightingBackend for SdkBackend {
    fn devices(&mut self) -> Result<Vec<BackendDevice>, BackendError> {
        let sdk = self.sdk()?;
        let mut out = Vec::new();
        for info in sdk.devices()? {
            // A device can vanish between the two calls; skip it then.
            let leds = match sdk.led_positions(&info.id) {
                Ok(leds) => leds,
                Err(SdkError::DeviceNotFound) => continue,
                Err(err) => return Err(err.into()),
            };
            let parts = sdk
                .channel_devices(&info.id, info.channel_count)
                .into_iter()
                .flatten()
                .map(|part| BackendPart {
                    kind: part.kind.label().to_string(),
                    led_count: part.led_count as usize,
                })
                .collect();
            out.push(BackendDevice {
                parts,
                id: info.id,
                model: info.model,
                device_type: info.device_type.as_str().to_string(),
                leds: leds
                    .into_iter()
                    .filter(|l| l.id != 0)
                    .map(|l| BackendLed {
                        id: l.id,
                        x: l.x,
                        y: l.y,
                    })
                    .collect(),
            });
        }
        Ok(out)
    }

    fn take_control(&mut self) -> Result<(), BackendError> {
        let sdk = self.sdk()?;
        // Shared access is the default; asking for it is harmless and keeps
        // iCUE and other SDK clients working (see "Shared mode" in docs/decisions.md).
        if let Err(err) = sdk.request_control(None, AccessLevel::Shared) {
            if err == SdkError::NotConnected {
                return Err(err.into());
            }
            tracing::debug!("CorsairRequestControl(shared): {err}");
        }
        sdk.set_layer_priority(self.layer_priority)?;
        Ok(())
    }

    fn paint(
        &mut self,
        device_id: &str,
        led_ids: &[u32],
        colors: &[Rgba],
    ) -> Result<(), BackendError> {
        self.buffer.clear();
        self.buffer
            .extend(led_ids.iter().zip(colors).map(|(id, c)| LedColor {
                id: *id,
                r: c.r,
                g: c.g,
                b: c.b,
                a: c.a,
            }));
        let sdk = self.sdk.as_ref().ok_or(BackendError::NotConnected)?;
        sdk.set_led_colors(device_id, &self.buffer)?;
        Ok(())
    }

    fn release_control(&mut self) -> Result<(), BackendError> {
        self.sdk()?.release_control(None)?;
        Ok(())
    }
}

/// [`Publisher`] on top of the broker link; drops messages while there is no
/// link (everything is published again on connect).
#[derive(Default)]
pub struct LinkPublisher {
    link: Option<MqttLink>,
}

impl Publisher for LinkPublisher {
    fn publish(&mut self, topic: &str, payload: &str, retain: bool) {
        if let Some(link) = &self.link {
            tracing::trace!("publish {topic} ({} bytes, retain {retain})", payload.len());
            if !link.publish(topic, payload.as_bytes(), retain) {
                tracing::debug!("MQTT publish queue full; dropped {topic}");
            }
        }
    }
}

enum Msg {
    Input(Input),
    ApplyConfig {
        config: Box<Config>,
        reconnect: bool,
    },
    Shutdown,
}

/// How to start the bridge.
pub struct BridgeOptions {
    pub config: Config,
    /// Where changed settings are written; `None` = do not write.
    pub config_path: Option<PathBuf>,
    /// Where the lighting state for "restore on start" lives.
    pub state_path: Option<PathBuf>,
    /// Version reported in discovery.
    pub sw_version: String,
    /// Called on the engine thread whenever the snapshot changes.
    pub on_snapshot: Box<dyn Fn(&Snapshot) + Send>,
}

struct Shared {
    snapshot: Mutex<Snapshot>,
    config: Mutex<Config>,
}

/// Handle to the running bridge.
pub struct Bridge {
    tx: Sender<Msg>,
    shared: Arc<Shared>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Bridge {
    /// Starts the engine thread, the SDK session and the broker connection.
    pub fn start(options: BridgeOptions) -> Bridge {
        let (tx, rx) = mpsc::channel::<Msg>();
        let mut config = options.config.clone();
        config.normalize();
        let backend = SdkBackend {
            sdk: None,
            layer_priority: config.lighting.layer_priority,
            buffer: Vec::new(),
        };
        let mut engine = Engine::new(
            backend,
            LinkPublisher::default(),
            config.engine_config(&options.sw_version),
        );
        let shared = Arc::new(Shared {
            snapshot: Mutex::new(engine.snapshot(Instant::now())),
            config: Mutex::new(config.clone()),
        });
        let thread_shared = shared.clone();
        let thread_tx = tx.clone();
        let thread = std::thread::Builder::new()
            .name("bridge-engine".into())
            .spawn(move || {
                let mut worker = Worker {
                    engine: &mut engine,
                    config,
                    options,
                    tx: thread_tx,
                    shared: thread_shared,
                    next_sdk_try: Instant::now(),
                    state_save_at: None,
                    next_heartbeat: Instant::now() + HEARTBEAT,
                };
                worker.run(rx);
            })
            .expect("spawn engine thread");
        Bridge {
            tx,
            shared,
            thread: Mutex::new(Some(thread)),
        }
    }

    /// Sends an input to the state machine.
    pub fn send(&self, input: Input) {
        let _ = self.tx.send(Msg::Input(input));
    }

    /// The latest snapshot.
    pub fn snapshot(&self) -> Snapshot {
        self.shared
            .snapshot
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// The current configuration (including changes made at run time).
    pub fn config(&self) -> Config {
        self.shared
            .config
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Applies new settings: saves them, reconfigures the state machine and
    /// reconnects to the broker when the connection settings changed (or
    /// `reconnect` is set because the password changed).
    pub fn apply_config(&self, config: Config, reconnect: bool) {
        let _ = self.tx.send(Msg::ApplyConfig {
            config: Box::new(config),
            reconnect,
        });
    }

    /// Releases SDK control, says goodbye to the broker and stops the
    /// thread. Blocks until that is done. Safe to call more than once.
    pub fn shutdown(&self) {
        let _ = self.tx.send(Msg::Shutdown);
        let thread = self.thread.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(thread) = thread {
            let _ = thread.join();
        }
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct Worker<'a> {
    engine: &'a mut Engine<SdkBackend, LinkPublisher>,
    config: Config,
    options: BridgeOptions,
    tx: Sender<Msg>,
    shared: Arc<Shared>,
    next_sdk_try: Instant,
    state_save_at: Option<Instant>,
    next_heartbeat: Instant,
}

impl Worker<'_> {
    fn run(&mut self, rx: mpsc::Receiver<Msg>) {
        tracing::info!(
            "bridge starting (base topic {}, discovery {})",
            self.config.base_topic(),
            if self.config.homeassistant.discovery {
                "on"
            } else {
                "off"
            }
        );
        if self.config.lighting.restore_on_start {
            if let Some(state) = self.load_state() {
                self.engine.set_restore(state);
            }
        }
        self.start_mqtt();
        loop {
            let now = Instant::now();
            if self.engine.backend().sdk.is_none() && now >= self.next_sdk_try {
                self.try_load_sdk();
                self.next_sdk_try = now + SDK_RETRY;
            }
            let mut deadline = self.next_heartbeat;
            if let Some(d) = self.engine.next_deadline(now) {
                deadline = deadline.min(d);
            }
            if let Some(d) = self.state_save_at {
                deadline = deadline.min(d);
            }
            if self.engine.backend().sdk.is_none() {
                deadline = deadline.min(self.next_sdk_try);
            }
            match rx.recv_timeout(deadline.saturating_duration_since(now)) {
                Ok(Msg::Input(input)) => {
                    if input == Input::SdkSession(SessionState::Connected) {
                        self.subscribe_sdk_events();
                    }
                    self.engine.handle(input, Instant::now());
                }
                Ok(Msg::ApplyConfig { config, reconnect }) => self.apply_config(*config, reconnect),
                Ok(Msg::Shutdown) | Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => self.engine.tick(Instant::now()),
            }
            self.after_step();
        }
        self.stop();
    }

    fn after_step(&mut self) {
        let now = Instant::now();
        if self.engine.take_config_dirty() {
            let e = self.engine.config();
            self.config.lighting.allow_mqtt_control = e.mqtt_control;
            self.config.lighting.effect_speed = e.effect_speed;
            self.config.lighting.excluded_device_ids = e.excluded_ids.clone();
            self.config.lighting.split_device_ids = e.split_ids.clone();
            self.config.lighting.light_names = e.names.clone();
            self.save_config();
        }
        if self.engine.take_state_dirty() && self.config.lighting.restore_on_start {
            self.state_save_at.get_or_insert(now + STATE_SAVE_DELAY);
        }
        if self.state_save_at.is_some_and(|at| at <= now) {
            self.state_save_at = None;
            self.save_state();
        }
        if self.engine.take_changed() {
            let snapshot = self.engine.snapshot(now);
            *self
                .shared
                .snapshot
                .lock()
                .unwrap_or_else(|e| e.into_inner()) = snapshot.clone();
            (self.options.on_snapshot)(&snapshot);
        }
        if now >= self.next_heartbeat {
            self.next_heartbeat = now + HEARTBEAT;
            let s = self.engine.snapshot(now);
            tracing::info!(
                "alive: iCUE SDK {}, MQTT {}, source {}, MQTT control {}, {} device(s)",
                s.sdk_state,
                if s.mqtt_connected {
                    "connected"
                } else {
                    "disconnected"
                },
                s.source,
                if s.mqtt_control { "allowed" } else { "off" },
                s.devices.iter().filter(|d| d.present).count()
            );
        }
    }

    fn try_load_sdk(&mut self) {
        match Sdk::load_default() {
            Ok(sdk) => {
                tracing::info!("iCUE SDK loaded from {}", sdk.dll_path().display());
                let tx = self.tx.clone();
                let result = sdk.connect(move |event| {
                    let input = match event {
                        SdkEvent::Session { state, details } => {
                            if state == SessionState::Connected {
                                tracing::info!(
                                    "iCUE {} (SDK server {}, client {})",
                                    details.host,
                                    details.server,
                                    details.client
                                );
                            } else if state == SessionState::ConnectionRefused {
                                tracing::warn!(
                                    "iCUE refused the SDK connection; enable the SDK in iCUE settings"
                                );
                            }
                            Input::SdkSession(state)
                        }
                        SdkEvent::DeviceConnection { .. } => Input::SdkDevicesChanged,
                    };
                    let _ = tx.send(Msg::Input(input));
                });
                match result {
                    Ok(()) => {
                        self.engine.backend_mut().sdk = Some(sdk);
                        self.engine.set_last_error(None);
                    }
                    Err(err) => {
                        tracing::error!("CorsairConnect failed: {err}");
                        self.engine.set_last_error(Some(format!(
                            "Starting the iCUE SDK session failed: {err}"
                        )));
                    }
                }
            }
            Err(err) => {
                let text = err.to_string();
                if self.engine.snapshot(Instant::now()).last_error.as_deref() != Some(text.as_str())
                {
                    tracing::error!("{text}");
                }
                self.engine.set_last_error(Some(text));
            }
        }
    }

    fn subscribe_sdk_events(&mut self) {
        if let Some(sdk) = &self.engine.backend().sdk {
            if let Err(err) = sdk.subscribe_events() {
                tracing::warn!("CorsairSubscribeForEvents failed: {err}");
            }
        }
    }

    fn start_mqtt(&mut self) {
        if !self.config.mqtt_configured() {
            tracing::warn!("no MQTT broker configured; open the settings to add one");
            self.engine.handle(
                Input::MqttDisconnected("MQTT broker is not configured".into()),
                Instant::now(),
            );
            return;
        }
        let password = resolve_password(&self.config.mqtt.username, &self.config.mqtt.host);
        if !self.config.mqtt.username.is_empty() && password.is_none() {
            tracing::warn!(
                "no password stored for MQTT user \"{}\"; run `icue-mqtt-bridge set-password` or enter it in the settings",
                self.config.mqtt.username
            );
        }
        let settings = self.config.mqtt_settings(password);
        let topics = self.config.topics();
        let mut subscriptions = topics.subscriptions();
        if let Some(birth) = &self.engine.config().birth_topic {
            subscriptions.push(birth.clone());
        }
        let tx = self.tx.clone();
        let link = MqttLink::start(settings, topics.status(), subscriptions, move |event| {
            let input = match event {
                MqttEvent::Connected => Input::MqttConnected,
                MqttEvent::Disconnected(reason) => Input::MqttDisconnected(reason),
                MqttEvent::Message { topic, payload } => Input::Mqtt { topic, payload },
            };
            let _ = tx.send(Msg::Input(input));
        });
        self.engine.publisher_mut().link = Some(link);
    }

    /// Closes the broker connection. With `clear_status` the retained status
    /// message is removed instead of set to `offline` (the base topic is
    /// being abandoned).
    fn stop_mqtt(&mut self, clear_status: bool) {
        if let Some(link) = self.engine.publisher_mut().link.take() {
            if clear_status {
                link.stop_with_status(&[], "");
            } else {
                link.stop(&[]);
            }
        }
        self.engine.handle(
            Input::MqttDisconnected("reconnecting".into()),
            Instant::now(),
        );
    }

    fn apply_config(&mut self, mut new: Config, reconnect: bool) {
        new.normalize();
        let old = std::mem::replace(&mut self.config, new);
        let link_changed = reconnect
            || old.mqtt != self.config.mqtt
            || old.homeassistant.birth_topic != self.config.homeassistant.birth_topic
            || old.homeassistant.discovery != self.config.homeassistant.discovery;
        self.engine.backend_mut().layer_priority = self.config.lighting.layer_priority;
        // Reconfigure first: discovery and retained topics of the old
        // identity are removed through the still-open old connection.
        self.engine.handle(
            Input::Reconfigure(Box::new(
                self.config.engine_config(&self.options.sw_version),
            )),
            Instant::now(),
        );
        if link_changed {
            tracing::info!("MQTT settings changed; reconnecting");
            self.stop_mqtt(old.base_topic() != self.config.base_topic());
            self.start_mqtt();
        }
        self.save_config();
        // A Reconfigure never marks the config dirty by itself.
        let _ = self.engine.take_config_dirty();
    }

    fn save_config(&mut self) {
        *self.shared.config.lock().unwrap_or_else(|e| e.into_inner()) = self.config.clone();
        if let Some(path) = &self.options.config_path {
            if let Err(err) = self.config.save(path) {
                tracing::error!("{err}");
                self.engine.set_last_error(Some(err.to_string()));
            }
        }
    }

    fn load_state(&self) -> Option<PersistedState> {
        let path = self.options.state_path.as_ref()?;
        let text = std::fs::read_to_string(path).ok()?;
        match serde_json::from_str(&text) {
            Ok(state) => Some(state),
            Err(err) => {
                tracing::warn!("ignoring {}: {err}", path.display());
                None
            }
        }
    }

    fn save_state(&self) {
        let Some(path) = &self.options.state_path else {
            return;
        };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        match serde_json::to_string_pretty(&self.engine.persisted_state()) {
            Ok(text) => {
                if let Err(err) = std::fs::write(path, text) {
                    tracing::warn!("cannot write {}: {err}", path.display());
                }
            }
            Err(err) => tracing::warn!("cannot serialise the lighting state: {err}"),
        }
    }

    fn stop(&mut self) {
        tracing::info!("bridge stopping");
        if self.config.lighting.restore_on_start {
            self.save_state();
        }
        // Always give the lighting back to iCUE first.
        self.engine.shutdown();
        if let Some(link) = self.engine.publisher_mut().link.take() {
            link.stop(&[]);
        }
        if let Some(sdk) = self.engine.backend_mut().sdk.take() {
            drop(sdk); // CorsairReleaseControl + CorsairDisconnect
        }
        tracing::info!("bridge stopped");
    }
}
