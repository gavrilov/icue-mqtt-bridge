//! State machine tests with a mock SDK and a mock publisher.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use icue_effects::{Effect, Rgb, Rgba};
use icue_ha::DiscoveryConfig;
use icue_mqtt::{LightCommand, Topics};
use icue_sdk::SessionState;
use serde_json::{json, Value};

use crate::engine::*;

#[derive(Debug, Clone, PartialEq)]
enum Call {
    TakeControl,
    Release,
    Paint { device: String, colors: Vec<Rgba> },
}

#[derive(Default)]
struct MockState {
    devices: Vec<BackendDevice>,
    calls: Vec<Call>,
    fail_devices: bool,
    /// What every LED shows now, by device id and LED id.
    leds: std::collections::BTreeMap<(String, u32), Rgba>,
}

#[derive(Clone, Default)]
struct MockBackend(Rc<RefCell<MockState>>);

impl LightingBackend for MockBackend {
    fn devices(&mut self) -> Result<Vec<BackendDevice>, BackendError> {
        let s = self.0.borrow();
        if s.fail_devices {
            return Err(BackendError::NotConnected);
        }
        Ok(s.devices.clone())
    }
    fn take_control(&mut self) -> Result<(), BackendError> {
        self.0.borrow_mut().calls.push(Call::TakeControl);
        Ok(())
    }
    fn paint(
        &mut self,
        device_id: &str,
        led_ids: &[u32],
        colors: &[Rgba],
    ) -> Result<(), BackendError> {
        assert_eq!(led_ids.len(), colors.len());
        let mut s = self.0.borrow_mut();
        if !s.devices.iter().any(|d| d.id == device_id) {
            return Err(BackendError::DeviceNotFound);
        }
        for (id, color) in led_ids.iter().zip(colors) {
            s.leds.insert((device_id.to_string(), *id), *color);
        }
        s.calls.push(Call::Paint {
            device: device_id.to_string(),
            colors: colors.to_vec(),
        });
        Ok(())
    }
    fn release_control(&mut self) -> Result<(), BackendError> {
        self.0.borrow_mut().calls.push(Call::Release);
        Ok(())
    }
}

#[derive(Clone, Default)]
struct MockPublisher(Rc<RefCell<Vec<(String, String, bool)>>>);

impl Publisher for MockPublisher {
    fn publish(&mut self, topic: &str, payload: &str, retain: bool) {
        self.0
            .borrow_mut()
            .push((topic.to_string(), payload.to_string(), retain));
    }
}

const KBD: &str = "{11111111-aaaa}";
const RAM: &str = "{22222222-bbbb}";
const HEADSET: &str = "{33333333-cccc}";
const KBD_LIGHT: &str = "k70_11111111";
const RAM_LIGHT: &str = "vengeance_22222222";

fn device(id: &str, model: &str, kind: &str, leds: u32) -> BackendDevice {
    BackendDevice {
        id: id.into(),
        model: model.into(),
        device_type: kind.into(),
        leds: (0..leds)
            .map(|i| BackendLed {
                id: i + 1,
                x: f64::from(i) * 10.0,
                y: 0.0,
            })
            .collect(),
        parts: vec![],
    }
}

fn config() -> EngineConfig {
    EngineConfig {
        topics: Topics::new("icue/test"),
        discovery: Some(DiscoveryConfig {
            prefix: "homeassistant".into(),
            client_id: "test".into(),
            device_name: "PC".into(),
            sw_version: "0.0.0".into(),
        }),
        birth_topic: Some("homeassistant/status".into()),
        fps: 30,
        default_transition: 0.0,
        sunrise_secs: 60.0,
        notify_flashes: 2,
        excluded_ids: vec![],
        excluded_types: vec![],
        split_ids: vec![],
        names: Default::default(),
        mqtt_control: true,
        effect_speed: 50,
    }
}

struct Rig {
    engine: Engine<MockBackend, MockPublisher>,
    backend: MockBackend,
    published: MockPublisher,
    t0: Instant,
}

impl Rig {
    fn new(cfg: EngineConfig) -> Self {
        let backend = MockBackend::default();
        backend.0.borrow_mut().devices = vec![
            device(KBD, "K70", "keyboard", 4),
            device(RAM, "VENGEANCE", "memory_module", 3),
        ];
        let published = MockPublisher::default();
        let engine = Engine::new(backend.clone(), published.clone(), cfg);
        Self {
            engine,
            backend,
            published,
            t0: Instant::now(),
        }
    }

    /// Engine with both links up and devices discovered.
    fn started(cfg: EngineConfig) -> Self {
        let mut rig = Self::new(cfg);
        rig.input(0, Input::MqttConnected);
        rig.input(0, Input::SdkSession(SessionState::Connecting));
        rig.input(0, Input::SdkSession(SessionState::Connected));
        rig.tick(1000);
        rig
    }

    fn at(&self, ms: u64) -> Instant {
        self.t0 + Duration::from_millis(ms)
    }

    fn input(&mut self, ms: u64, input: Input) {
        let now = self.at(ms);
        self.engine.handle(input, now);
    }

    fn tick(&mut self, ms: u64) {
        let now = self.at(ms);
        self.engine.tick(now);
    }

    fn mqtt(&mut self, ms: u64, topic: &str, payload: &str) {
        self.input(
            ms,
            Input::Mqtt {
                topic: topic.into(),
                payload: payload.as_bytes().to_vec(),
            },
        );
    }

    fn set(&mut self, ms: u64, light: &str, payload: Value) {
        self.mqtt(ms, &format!("icue/test/{light}/set"), &payload.to_string());
    }

    fn calls(&self) -> Vec<Call> {
        self.backend.0.borrow().calls.clone()
    }

    fn clear(&mut self) {
        self.backend.0.borrow_mut().calls.clear();
        self.published.0.borrow_mut().clear();
    }

    /// Last painted colours of a device.
    fn shown(&self, device: &str) -> Option<Vec<Rgba>> {
        self.calls().into_iter().rev().find_map(|c| match c {
            Call::Paint { device: d, colors } if d == device => Some(colors),
            _ => None,
        })
    }

    fn paints(&self) -> usize {
        self.calls()
            .iter()
            .filter(|c| matches!(c, Call::Paint { .. }))
            .count()
    }

    /// Last payload published on a topic.
    fn last(&self, topic: &str) -> Option<String> {
        self.published
            .0
            .borrow()
            .iter()
            .rev()
            .find(|(t, _, _)| t == topic)
            .map(|(_, p, _)| p.clone())
    }

    fn state(&self, light: &str) -> Value {
        let raw = self
            .last(&format!("icue/test/{light}/state"))
            .unwrap_or_else(|| panic!("no state published for {light}"));
        serde_json::from_str(&raw).unwrap()
    }
}

fn opaque(r: u8, g: u8, b: u8) -> Rgba {
    Rgba::opaque(Rgb::new(r, g, b))
}

const BLACK: Rgba = Rgba {
    r: 0,
    g: 0,
    b: 0,
    a: 255,
};

#[test]
fn on_start_icue_stays_in_charge_and_lights_report_on_with_source_icue() {
    let rig = Rig::started(config());
    assert!(
        rig.calls().is_empty(),
        "nothing is painted or requested on start"
    );
    assert_eq!(rig.last("icue/test/status").as_deref(), Some("online"));
    assert_eq!(rig.last("icue/test/source").as_deref(), Some("icue"));
    assert_eq!(rig.last("icue/test/mqtt_control").as_deref(), Some("ON"));
    assert_eq!(
        rig.last("icue/test/sdk_state").as_deref(),
        Some("connected")
    );
    assert_eq!(rig.last("icue/test/device_count").as_deref(), Some("2"));
    assert_eq!(
        rig.state("pc"),
        json!({"state":"ON","source":"icue","effect":"iCUE profile"})
    );
    assert_eq!(
        rig.state(KBD_LIGHT),
        json!({"state":"ON","source":"icue","effect":"iCUE profile"})
    );
    assert_eq!(
        rig.last("icue/test/pc/availability").as_deref(),
        Some("online")
    );
    assert_eq!(
        rig.last(&format!("icue/test/{RAM_LIGHT}/availability"))
            .as_deref(),
        Some("online")
    );
    // Discovery: group light + one light per device.
    for topic in [
        "homeassistant/light/icue_test/pc/config",
        "homeassistant/light/icue_test/k70_11111111/config",
        "homeassistant/light/icue_test/vengeance_22222222/config",
        "homeassistant/binary_sensor/icue_test/mqtt_control/config",
    ] {
        assert!(rig.last(topic).is_some_and(|p| !p.is_empty()), "{topic}");
    }
    assert!(rig.engine.next_deadline(rig.at(2000)).is_none(), "idle");
}

#[test]
fn mqtt_on_with_color_takes_control_and_paints_every_device() {
    let mut rig = Rig::started(config());
    rig.set(
        2000,
        "pc",
        json!({"state":"ON","color":{"r":255,"g":0,"b":0},"brightness":128}),
    );
    let calls = rig.calls();
    assert_eq!(
        calls[0],
        Call::TakeControl,
        "control is requested before painting"
    );
    assert_eq!(rig.shown(KBD).unwrap(), vec![opaque(128, 0, 0); 4]);
    assert_eq!(rig.shown(RAM).unwrap(), vec![opaque(128, 0, 0); 3]);
    assert_eq!(
        rig.state("pc"),
        json!({"state":"ON","source":"mqtt","color_mode":"rgb","color":{"r":255,"g":0,"b":0},"brightness":128,"effect":"Static"})
    );
    assert_eq!(rig.state(KBD_LIGHT)["color"], json!({"r":255,"g":0,"b":0}));
    assert_eq!(rig.last("icue/test/source").as_deref(), Some("mqtt"));
    // A static colour needs no render loop.
    assert!(rig.engine.next_deadline(rig.at(2001)).is_none());
    // Repeating the same command does not repaint.
    let before = rig.paints();
    rig.set(
        2100,
        "pc",
        json!({"state":"ON","color":{"r":255,"g":0,"b":0},"brightness":128}),
    );
    assert_eq!(rig.paints(), before);
}

#[test]
fn mqtt_off_makes_the_pc_dark_and_keeps_the_layer() {
    let mut rig = Rig::started(config());
    rig.set(
        2000,
        "pc",
        json!({"state":"ON","color":{"r":0,"g":255,"b":0}}),
    );
    rig.clear();
    rig.set(3000, "pc", json!({"state":"OFF"}));
    assert_eq!(
        rig.shown(KBD).unwrap(),
        vec![BLACK; 4],
        "opaque black, not transparent"
    );
    assert_eq!(rig.shown(RAM).unwrap(), vec![BLACK; 3]);
    assert!(
        !rig.calls().contains(&Call::Release),
        "the layer is kept so the iCUE profile does not show through"
    );
    assert_eq!(rig.state("pc")["state"], "OFF");
    assert_eq!(rig.state(KBD_LIGHT)["state"], "OFF");
    assert_eq!(rig.last("icue/test/source").as_deref(), Some("mqtt"));
}

#[test]
fn mqtt_off_straight_from_the_icue_profile_also_goes_dark() {
    // "All lights off" in the home right after the bridge started.
    let mut rig = Rig::started(config());
    rig.set(2000, "pc", json!({"state":"OFF"}));
    assert_eq!(rig.calls()[0], Call::TakeControl);
    assert_eq!(rig.shown(KBD).unwrap(), vec![BLACK; 4]);
    assert_eq!(rig.state("pc")["state"], "OFF");
}

#[test]
fn use_icue_profile_releases_the_layer_and_publishes_on_with_source_icue() {
    let mut rig = Rig::started(config());
    rig.set(2000, "pc", json!({"state":"OFF"}));
    rig.clear();
    rig.input(3000, Input::UseIcueProfile);
    assert_eq!(rig.shown(KBD).unwrap(), vec![Rgba::TRANSPARENT; 4]);
    assert_eq!(rig.shown(RAM).unwrap(), vec![Rgba::TRANSPARENT; 3]);
    assert_eq!(
        rig.calls().last(),
        Some(&Call::Release),
        "released after clearing"
    );
    assert_eq!(
        rig.state("pc"),
        json!({"state":"ON","source":"icue","effect":"iCUE profile"})
    );
    assert_eq!(
        rig.state(RAM_LIGHT),
        json!({"state":"ON","source":"icue","effect":"iCUE profile"})
    );
    assert_eq!(rig.last("icue/test/source").as_deref(), Some("icue"));
    assert!(rig.engine.next_deadline(rig.at(3001)).is_none());

    // The next command takes over again.
    rig.clear();
    rig.set(
        4000,
        "pc",
        json!({"state":"ON","color":{"r":0,"g":0,"b":255}}),
    );
    assert_eq!(rig.calls()[0], Call::TakeControl);
    assert_eq!(rig.shown(KBD).unwrap(), vec![opaque(0, 0, 255); 4]);
    assert_eq!(rig.last("icue/test/source").as_deref(), Some("mqtt"));
}

#[test]
fn use_icue_profile_is_also_reachable_over_mqtt() {
    let mut rig = Rig::started(config());
    rig.set(
        2000,
        "pc",
        json!({"state":"ON","color":{"r":9,"g":9,"b":9}}),
    );
    rig.clear();
    rig.mqtt(3000, "icue/test/use_icue_profile", "PRESS");
    assert_eq!(rig.calls().last(), Some(&Call::Release));
    assert_eq!(
        rig.state("pc"),
        json!({"state":"ON","source":"icue","effect":"iCUE profile"})
    );
}

#[test]
fn mqtt_control_off_releases_and_ignores_mqtt_commands() {
    let mut rig = Rig::started(config());
    rig.set(
        2000,
        "pc",
        json!({"state":"ON","color":{"r":255,"g":0,"b":0}}),
    );
    rig.clear();
    rig.input(3000, Input::SetMqttControl(false));
    assert_eq!(rig.shown(KBD).unwrap(), vec![Rgba::TRANSPARENT; 4]);
    assert_eq!(
        rig.calls().last(),
        Some(&Call::Release),
        "SDK control released completely"
    );
    assert_eq!(rig.last("icue/test/mqtt_control").as_deref(), Some("OFF"));
    assert_eq!(rig.last("icue/test/source").as_deref(), Some("icue"));
    assert_eq!(
        rig.state("pc"),
        json!({"state":"ON","source":"icue","effect":"iCUE profile"})
    );
    assert!(rig.engine.take_config_dirty(), "the toggle is persisted");

    // Commands are ignored: nothing is painted, the unchanged state is published.
    rig.clear();
    rig.set(
        4000,
        "pc",
        json!({"state":"ON","color":{"r":0,"g":255,"b":0}}),
    );
    rig.set(4100, KBD_LIGHT, json!({"state":"OFF"}));
    rig.mqtt(4200, "icue/test/effect_speed/set", "90");
    assert!(
        rig.calls().is_empty(),
        "no MQTT controller can change the lighting"
    );
    assert_eq!(
        rig.state("pc"),
        json!({"state":"ON","source":"icue","effect":"iCUE profile"})
    );
    assert_eq!(
        rig.state(KBD_LIGHT),
        json!({"state":"ON","source":"icue","effect":"iCUE profile"})
    );
    assert_eq!(
        rig.last("icue/test/effect_speed/state").as_deref(),
        Some("50")
    );
    // Commands from the app window count as MQTT commands too.
    rig.input(
        4300,
        Input::LightCommand {
            light_id: "pc".into(),
            command: LightCommand {
                state: Some(false),
                ..Default::default()
            },
        },
    );
    assert!(rig.calls().is_empty());
}

#[test]
fn turning_mqtt_control_back_on_waits_for_the_next_command() {
    let mut rig = Rig::started(config());
    rig.set(
        2000,
        "pc",
        json!({"state":"ON","color":{"r":255,"g":0,"b":0}}),
    );
    rig.input(3000, Input::SetMqttControl(false));
    rig.clear();
    rig.input(4000, Input::SetMqttControl(true));
    rig.tick(4500);
    assert!(
        rig.calls().is_empty(),
        "the lighting does not change by itself"
    );
    assert_eq!(rig.last("icue/test/mqtt_control").as_deref(), Some("ON"));
    assert_eq!(
        rig.state("pc"),
        json!({"state":"ON","source":"icue","effect":"iCUE profile"})
    );
    assert_eq!(rig.last("icue/test/source").as_deref(), Some("icue"));

    rig.set(5000, "pc", json!({"state":"ON","brightness":255}));
    assert_eq!(rig.calls()[0], Call::TakeControl);
    assert_eq!(
        rig.shown(KBD).unwrap(),
        vec![opaque(255, 0, 0); 4],
        "the last colour is remembered"
    );
}

#[test]
fn per_device_commands_only_touch_that_device() {
    let mut rig = Rig::started(config());
    rig.set(
        2000,
        KBD_LIGHT,
        json!({"state":"ON","color":{"r":1,"g":2,"b":3}}),
    );
    assert_eq!(rig.shown(KBD).unwrap(), vec![opaque(1, 2, 3); 4]);
    assert!(rig.shown(RAM).is_none(), "RAM still shows the iCUE profile");
    assert_eq!(
        rig.state(RAM_LIGHT),
        json!({"state":"ON","source":"icue","effect":"iCUE profile"})
    );
    assert_eq!(rig.state(KBD_LIGHT)["source"], "mqtt");
    assert_eq!(rig.last("icue/test/source").as_deref(), Some("mqtt"));
    // The group follows the only lit device.
    assert_eq!(rig.state("pc")["color"], json!({"r":1,"g":2,"b":3}));

    // All devices off -> the group is off.
    rig.set(3000, KBD_LIGHT, json!({"state":"OFF"}));
    rig.set(3100, RAM_LIGHT, json!({"state":"OFF"}));
    assert_eq!(rig.state("pc")["state"], "OFF");
    // A group command brings every device back.
    rig.set(4000, "pc", json!({"state":"ON"}));
    assert_eq!(rig.state(RAM_LIGHT)["state"], "ON");
    assert!(rig.shown(RAM).unwrap().iter().all(|c| c.a == 255));
}

#[test]
fn unknown_lights_and_bad_payloads_are_ignored() {
    let mut rig = Rig::started(config());
    rig.clear();
    rig.set(2000, "nope", json!({"state":"ON"}));
    rig.mqtt(2100, "icue/test/pc/set", "not json");
    rig.mqtt(
        2200,
        "icue/test/pc/set",
        r#"{"state":"ON","effect":"Disco"}"#,
    );
    rig.mqtt(2300, "icue/test/effect_speed/set", "fast");
    rig.mqtt(2400, "some/other/topic", "x");
    assert!(rig.calls().is_empty());
}

#[test]
fn transition_fades_smoothly_and_then_goes_idle() {
    let mut rig = Rig::started(config());
    rig.set(
        2000,
        "pc",
        json!({"state":"ON","color":{"r":200,"g":0,"b":0}}),
    );
    rig.clear();
    rig.set(
        3000,
        "pc",
        json!({"state":"ON","color":{"r":0,"g":0,"b":200},"transition":2}),
    );
    assert_eq!(
        rig.paints(),
        0,
        "the fade starts at the colour already shown"
    );
    assert!(
        rig.engine.next_deadline(rig.at(3001)).is_some(),
        "render loop runs during a fade"
    );
    rig.tick(4000);
    assert_eq!(rig.shown(KBD).unwrap()[0], opaque(100, 0, 100), "half way");
    rig.tick(5000);
    assert_eq!(rig.shown(KBD).unwrap()[0], opaque(0, 0, 200));
    assert!(
        rig.engine.next_deadline(rig.at(5001)).is_none(),
        "idle after the fade"
    );
    // The state was published once at the start with the target colour.
    assert_eq!(rig.state("pc")["color"], json!({"r":0,"g":0,"b":200}));
}

#[test]
fn fading_in_from_the_icue_profile_and_off_with_transition() {
    let mut rig = Rig::started(config());
    rig.set(
        2000,
        "pc",
        json!({"state":"ON","color":{"r":0,"g":250,"b":0},"transition":1}),
    );
    let first = rig.shown(KBD).unwrap()[0];
    assert_eq!(first.a, 0, "starts transparent over the iCUE profile");
    rig.tick(2500);
    let mid = rig.shown(KBD).unwrap()[0];
    assert_eq!(
        (mid.g, mid.a),
        (250, 128),
        "cross-fade through alpha, not through black"
    );
    rig.tick(3000);
    assert_eq!(rig.shown(KBD).unwrap()[0], opaque(0, 250, 0));

    rig.set(4000, "pc", json!({"state":"OFF","transition":1}));
    rig.tick(4500);
    assert_eq!(rig.shown(KBD).unwrap()[0], opaque(0, 125, 0));
    rig.tick(5000);
    assert_eq!(rig.shown(KBD).unwrap()[0], BLACK);
    assert!(!rig.calls().contains(&Call::Release));
}

#[test]
fn effects_keep_the_render_loop_running_only_while_they_animate() {
    let mut rig = Rig::started(config());
    rig.set(
        2000,
        "pc",
        json!({"state":"ON","color":{"r":0,"g":0,"b":255},"effect":"Breathing"}),
    );
    assert_eq!(rig.state("pc")["effect"], "Breathing");
    let deadline = rig.engine.next_deadline(rig.at(2000)).expect("animating");
    assert!(
        deadline <= rig.at(2000) + Duration::from_millis(34),
        "about 30 fps"
    );
    let dim = rig.shown(KBD).unwrap()[0];
    rig.tick(4000); // half a period at default speed
    let bright = rig.shown(KBD).unwrap()[0];
    assert!(dim.b < 40 && bright.b == 255, "{dim:?} -> {bright:?}");

    // Back to a static colour: one more paint, then idle.
    rig.set(5000, "pc", json!({"state":"ON","effect":"Static"}));
    assert_eq!(rig.shown(KBD).unwrap()[0], opaque(0, 0, 255));
    assert!(rig.engine.next_deadline(rig.at(5001)).is_none());
    let before = rig.paints();
    rig.tick(6000);
    assert_eq!(rig.paints(), before, "no busy painting");
}

#[test]
fn spatial_effects_use_led_positions() {
    let mut rig = Rig::started(config());
    rig.set(2000, "pc", json!({"state":"ON","effect":"Rainbow wave"}));
    let frame = rig.shown(KBD).unwrap();
    assert_ne!(frame[0], frame[2], "different LEDs, different hues");
    assert!(frame.iter().all(|c| c.a == 255));
}

#[test]
fn sunrise_ends_by_itself_and_holds_warm_white() {
    let mut rig = Rig::started(config());
    rig.set(
        2000,
        "pc",
        json!({"state":"ON","effect":"Sunrise","brightness":255}),
    );
    let start = rig.shown(KBD).unwrap()[0];
    assert!(start.r < 10 && start.g == 0);
    assert!(rig.engine.next_deadline(rig.at(2001)).is_some());
    rig.tick(2000 + 60_000);
    assert_eq!(rig.shown(KBD).unwrap()[0], opaque(255, 197, 143));
    assert!(rig.engine.next_deadline(rig.at(2000 + 60_001)).is_none());
    assert_eq!(rig.state("pc")["effect"], "Sunrise");
}

#[test]
fn notify_flashes_and_returns_to_the_previous_state() {
    let mut rig = Rig::started(config());
    rig.set(
        2000,
        "pc",
        json!({"state":"ON","color":{"r":0,"g":0,"b":200}}),
    );
    rig.set(
        3000,
        "pc",
        json!({"state":"ON","effect":"Notify","color":{"r":255,"g":0,"b":0}}),
    );
    assert_eq!(rig.state("pc")["effect"], "Notify");
    rig.tick(3200);
    assert_eq!(rig.shown(KBD).unwrap()[0], opaque(255, 0, 0), "flash peak");
    rig.tick(3600);
    assert_eq!(
        rig.shown(KBD).unwrap()[0],
        opaque(0, 0, 200),
        "gap shows the previous colour"
    );
    rig.tick(3000 + 1500); // 2 flashes x 0.7 s are over
    assert_eq!(rig.shown(KBD).unwrap()[0], opaque(0, 0, 200));
    assert_eq!(rig.state("pc")["effect"], "Static");
    assert_eq!(rig.state("pc")["color"], json!({"r":0,"g":0,"b":200}));
    assert!(rig.engine.next_deadline(rig.at(4600)).is_none());
}

#[test]
fn notify_over_the_icue_profile_releases_control_afterwards() {
    let mut rig = Rig::started(config());
    rig.set(
        2000,
        "pc",
        json!({"state":"ON","effect":"Notify","color":{"r":0,"g":255,"b":0}}),
    );
    assert_eq!(rig.calls()[0], Call::TakeControl);
    rig.tick(2200);
    assert_eq!(rig.shown(KBD).unwrap()[0], opaque(0, 255, 0));
    rig.tick(2000 + 1500);
    assert_eq!(rig.shown(KBD).unwrap(), vec![Rgba::TRANSPARENT; 4]);
    assert_eq!(rig.calls().last(), Some(&Call::Release));
    assert_eq!(
        rig.state("pc"),
        json!({"state":"ON","source":"icue","effect":"iCUE profile"})
    );
    assert_eq!(rig.last("icue/test/source").as_deref(), Some("icue"));
}

#[test]
fn effect_speed_is_settable_and_published() {
    let mut rig = Rig::started(config());
    rig.mqtt(2000, "icue/test/effect_speed/set", "75");
    assert_eq!(
        rig.last("icue/test/effect_speed/state").as_deref(),
        Some("75")
    );
    assert!(rig.engine.take_config_dirty());
    rig.input(2100, Input::SetEffectSpeed(20));
    assert_eq!(
        rig.last("icue/test/effect_speed/state").as_deref(),
        Some("20")
    );
    assert_eq!(rig.engine.snapshot(rig.at(2100)).effect_speed, 20);
}

#[test]
fn excluded_devices_stay_under_icue() {
    let mut cfg = config();
    cfg.excluded_types = vec!["headset".into()];
    cfg.excluded_ids = vec![RAM.to_ascii_uppercase()];
    let mut rig = Rig::new(cfg);
    rig.backend
        .0
        .borrow_mut()
        .devices
        .push(device(HEADSET, "VOID", "headset", 2));
    rig.input(0, Input::MqttConnected);
    rig.input(0, Input::SdkSession(SessionState::Connected));
    rig.tick(1000);
    assert!(rig
        .last("homeassistant/light/icue_test/void_33333333/config")
        .is_some_and(|p| p.is_empty()));
    assert!(rig
        .last("homeassistant/light/icue_test/vengeance_22222222/config")
        .is_some_and(|p| p.is_empty()));
    rig.set(
        2000,
        "pc",
        json!({"state":"ON","color":{"r":5,"g":5,"b":5}}),
    );
    assert!(rig.shown(KBD).is_some());
    assert!(rig.shown(RAM).is_none() && rig.shown(HEADSET).is_none());
    rig.set(2100, "void_33333333", json!({"state":"OFF"}));
    assert!(
        rig.shown(HEADSET).is_none(),
        "excluded lights do not accept commands"
    );
    let snap = rig.engine.snapshot(rig.at(2100));
    assert_eq!(snap.devices.iter().filter(|d| d.included).count(), 1);
}

#[test]
fn excluding_a_painted_device_hands_it_back_and_including_follows_the_group() {
    let mut rig = Rig::started(config());
    rig.set(
        2000,
        "pc",
        json!({"state":"ON","color":{"r":50,"g":0,"b":0}}),
    );
    rig.clear();
    rig.input(
        3000,
        Input::SetDeviceIncluded {
            device_id: RAM.into(),
            included: false,
        },
    );
    assert_eq!(rig.shown(RAM).unwrap(), vec![Rgba::TRANSPARENT; 3]);
    assert!(rig
        .last("homeassistant/light/icue_test/vengeance_22222222/config")
        .is_some_and(|p| p.is_empty()));
    assert!(rig.engine.take_config_dirty());
    assert_eq!(rig.engine.config().excluded_ids, vec![RAM.to_string()]);
    assert!(
        !rig.calls().contains(&Call::Release),
        "the keyboard is still painted"
    );

    rig.clear();
    rig.input(
        4000,
        Input::SetDeviceIncluded {
            device_id: RAM.into(),
            included: true,
        },
    );
    assert_eq!(rig.shown(RAM).unwrap(), vec![opaque(50, 0, 0); 3]);
    assert!(rig
        .last("homeassistant/light/icue_test/vengeance_22222222/config")
        .is_some_and(|p| !p.is_empty()));
    assert!(rig.engine.config().excluded_ids.is_empty());
}

#[test]
fn losing_icue_marks_lights_unavailable_and_reconnect_repaints() {
    let mut rig = Rig::started(config());
    rig.set(
        2000,
        "pc",
        json!({"state":"ON","color":{"r":0,"g":100,"b":0}}),
    );
    rig.clear();
    rig.input(3000, Input::SdkSession(SessionState::ConnectionLost));
    assert_eq!(
        rig.last("icue/test/pc/availability").as_deref(),
        Some("offline")
    );
    assert_eq!(
        rig.last(&format!("icue/test/{KBD_LIGHT}/availability"))
            .as_deref(),
        Some("offline")
    );
    assert_eq!(
        rig.last("icue/test/sdk_state").as_deref(),
        Some("connection_lost")
    );
    // Commands while iCUE is away are ignored.
    rig.set(3500, "pc", json!({"state":"OFF"}));
    assert!(rig.calls().is_empty());
    assert!(rig.engine.next_deadline(rig.at(3600)).is_none());

    rig.input(5000, Input::SdkSession(SessionState::Connected));
    assert_eq!(
        rig.calls()[0],
        Call::TakeControl,
        "control is requested again"
    );
    assert_eq!(rig.shown(KBD).unwrap(), vec![opaque(0, 100, 0); 4]);
    assert_eq!(rig.shown(RAM).unwrap(), vec![opaque(0, 100, 0); 3]);
    assert_eq!(
        rig.last("icue/test/pc/availability").as_deref(),
        Some("online")
    );
    assert_eq!(rig.state("pc")["state"], "ON");
}

#[test]
fn device_hotplug_updates_availability_and_discovery() {
    let mut rig = Rig::started(config());
    rig.set(
        2000,
        "pc",
        json!({"state":"ON","color":{"r":7,"g":7,"b":7}}),
    );
    // Unplug the keyboard.
    rig.backend.0.borrow_mut().devices.retain(|d| d.id != KBD);
    rig.input(3000, Input::SdkDevicesChanged);
    assert!(
        rig.engine.next_deadline(rig.at(3000)).is_some(),
        "debounced rescan pending"
    );
    rig.tick(3500);
    assert_eq!(
        rig.last(&format!("icue/test/{KBD_LIGHT}/availability"))
            .as_deref(),
        Some("offline")
    );
    assert_eq!(rig.last("icue/test/device_count").as_deref(), Some("1"));
    assert_eq!(
        rig.last("icue/test/pc/availability").as_deref(),
        Some("online")
    );

    // Plug it back in together with a new mouse.
    rig.clear();
    {
        let mut s = rig.backend.0.borrow_mut();
        s.devices.push(device(KBD, "K70", "keyboard", 4));
        s.devices.push(device("{44444444}", "M65", "mouse", 2));
    }
    rig.input(4000, Input::SdkDevicesChanged);
    rig.tick(4500);
    assert_eq!(
        rig.last(&format!("icue/test/{KBD_LIGHT}/availability"))
            .as_deref(),
        Some("online")
    );
    assert_eq!(
        rig.shown(KBD).unwrap(),
        vec![opaque(7, 7, 7); 4],
        "repainted"
    );
    assert!(rig
        .last("homeassistant/light/icue_test/m65_44444444/config")
        .is_some_and(|p| p.contains("\"M65\"")));
    assert_eq!(
        rig.shown("{44444444}").unwrap(),
        vec![opaque(7, 7, 7); 2],
        "a new device follows the group light"
    );
    assert_eq!(rig.last("icue/test/device_count").as_deref(), Some("3"));
}

#[test]
fn birth_message_and_reconnect_republish_discovery_and_state() {
    let mut rig = Rig::started(config());
    rig.set(2000, "pc", json!({"state":"OFF"}));
    rig.clear();
    rig.mqtt(3000, "homeassistant/status", "offline");
    assert!(rig.published.0.borrow().is_empty());
    rig.mqtt(3100, "homeassistant/status", "online");
    assert!(rig
        .last("homeassistant/light/icue_test/pc/config")
        .is_some());
    assert_eq!(rig.state("pc")["state"], "OFF");
    assert_eq!(rig.last("icue/test/status").as_deref(), Some("online"));

    rig.clear();
    rig.input(4000, Input::MqttDisconnected("network error".into()));
    assert_eq!(
        rig.engine.snapshot(rig.at(4000)).mqtt_error.as_deref(),
        Some("network error")
    );
    rig.set(4100, "pc", json!({"state":"ON"}));
    assert!(
        rig.published.0.borrow().is_empty(),
        "nothing is published while offline"
    );
    rig.input(5000, Input::MqttConnected);
    assert!(rig
        .last("homeassistant/light/icue_test/pc/config")
        .is_some());
    assert_eq!(rig.state("pc")["state"], "ON");
    assert!(rig
        .published
        .0
        .borrow()
        .iter()
        .all(|(_, _, retain)| *retain));
}

#[test]
fn discovery_can_be_disabled_and_the_contract_still_works() {
    let mut cfg = config();
    cfg.discovery = None;
    cfg.birth_topic = None;
    let mut rig = Rig::started(cfg);
    assert!(rig
        .published
        .0
        .borrow()
        .iter()
        .all(|(t, _, _)| t.starts_with("icue/test/")));
    rig.set(
        2000,
        "pc",
        json!({"state":"ON","color":{"r":1,"g":1,"b":1}}),
    );
    assert_eq!(rig.state("pc")["state"], "ON");
    rig.mqtt(2100, "icue/test/pc/set", "OFF");
    assert_eq!(rig.state("pc")["state"], "OFF");
}

#[test]
fn reconfigure_cleans_up_old_discovery_and_topics() {
    let mut rig = Rig::started(config());
    rig.clear();
    let mut new = config();
    new.topics = Topics::new("icue/other");
    new.discovery = None;
    rig.input(2000, Input::Reconfigure(Box::new(new)));
    assert_eq!(
        rig.last("homeassistant/light/icue_test/pc/config")
            .as_deref(),
        Some("")
    );
    assert_eq!(
        rig.last("homeassistant/light/icue_test/k70_11111111/config")
            .as_deref(),
        Some("")
    );
    assert_eq!(rig.last("icue/test/pc/state").as_deref(), Some(""));
    assert_eq!(rig.last("icue/other/status").as_deref(), Some("online"));
    assert!(rig.last("icue/other/pc/state").is_some());
}

#[test]
fn restore_on_start_reapplies_the_saved_state() {
    let mut first = Rig::started(config());
    first.set(
        2000,
        "pc",
        json!({"state":"ON","color":{"r":10,"g":20,"b":30},"brightness":255}),
    );
    first.set(2100, RAM_LIGHT, json!({"state":"OFF"}));
    assert!(first.engine.take_state_dirty());
    let saved = first.engine.persisted_state();
    let text = serde_json::to_string(&saved).unwrap();
    let saved: PersistedState = serde_json::from_str(&text).unwrap();

    let mut rig = Rig::new(config());
    rig.engine.set_restore(saved);
    rig.input(0, Input::MqttConnected);
    rig.input(0, Input::SdkSession(SessionState::Connected));
    assert_eq!(rig.shown(KBD).unwrap(), vec![opaque(10, 20, 30); 4]);
    assert_eq!(rig.shown(RAM).unwrap(), vec![BLACK; 3]);
    assert_eq!(rig.state(KBD_LIGHT)["state"], "ON");
    assert_eq!(rig.state(RAM_LIGHT)["state"], "OFF");
}

#[test]
fn shutdown_always_hands_the_lighting_back() {
    let mut rig = Rig::started(config());
    rig.set(2000, "pc", json!({"state":"OFF"}));
    rig.clear();
    rig.engine.shutdown();
    assert_eq!(rig.shown(KBD).unwrap(), vec![Rgba::TRANSPARENT; 4]);
    assert_eq!(rig.shown(RAM).unwrap(), vec![Rgba::TRANSPARENT; 3]);
    assert_eq!(rig.calls().last(), Some(&Call::Release));
}

#[test]
fn snapshot_reflects_the_state_for_the_ui() {
    let mut rig = Rig::started(config());
    let snap = rig.engine.snapshot(rig.at(1500));
    assert!(snap.sdk_connected && snap.mqtt_connected && snap.mqtt_control);
    assert_eq!(snap.source, "icue");
    assert_eq!(snap.group.state, "on");
    assert_eq!(snap.devices.len(), 2);
    assert_eq!(snap.devices[0].led_count, 4);
    assert_eq!(snap.effects.len(), 9);
    rig.set(
        2000,
        "pc",
        json!({"state":"ON","color":{"r":1,"g":2,"b":3},"brightness":9,"effect":"Candle"}),
    );
    let snap = rig.engine.snapshot(rig.at(2000));
    assert_eq!(snap.source, "mqtt");
    assert_eq!(snap.group.color, [1, 2, 3]);
    assert_eq!(snap.group.brightness, 9);
    assert_eq!(snap.group.effect, "Candle");
    assert!(rig.engine.take_changed());
    assert!(!rig.engine.take_changed());
    assert_eq!(Effect::from_name(snap.group.effect), Some(Effect::Candle));
}

#[test]
fn device_list_failures_are_reported_not_fatal() {
    let mut rig = Rig::new(config());
    rig.backend.0.borrow_mut().fail_devices = true;
    rig.input(0, Input::SdkSession(SessionState::Connected));
    assert!(rig.engine.snapshot(rig.at(0)).last_error.is_some());
    rig.backend.0.borrow_mut().fail_devices = false;
    rig.tick(1000);
    assert_eq!(rig.engine.snapshot(rig.at(1000)).devices.len(), 2);
}

#[test]
fn slow_effects_never_schedule_a_deadline_in_the_past() {
    // Sunrise over 15 minutes renders the same 8-bit frame for many ticks.
    let mut cfg = config();
    cfg.sunrise_secs = 900.0;
    let mut rig = Rig::started(cfg);
    rig.set(2000, "pc", json!({"state":"ON","effect":"Sunrise"}));
    let mut now = 2000;
    let before = rig.paints();
    for _ in 0..90 {
        let deadline = rig
            .engine
            .next_deadline(rig.at(now))
            .expect("still animating");
        assert!(
            deadline >= rig.at(now) + Duration::from_millis(30),
            "the next frame must be about one frame interval away, not immediately"
        );
        now += 34;
        rig.tick(now);
    }
    assert!(
        rig.paints() - before < 20,
        "identical frames are not sent to the SDK again"
    );
}

#[test]
fn picking_a_color_leaves_effects_that_ignore_the_color() {
    let mut rig = Rig::started(config());
    rig.set(2000, "pc", json!({"state":"ON","effect":"Sunrise"}));
    rig.set(
        3000,
        "pc",
        json!({"state":"ON","color":{"r":9,"g":99,"b":199}}),
    );
    assert_eq!(rig.state("pc")["effect"], "Static");
    assert_eq!(rig.shown(KBD).unwrap()[0], opaque(9, 99, 199));
    // Effects drawn in the selected colour keep running.
    rig.set(4000, "pc", json!({"state":"ON","effect":"Breathing"}));
    rig.set(
        5000,
        "pc",
        json!({"state":"ON","color":{"r":255,"g":0,"b":0}}),
    );
    assert_eq!(rig.state("pc")["effect"], "Breathing");
    // Brightness alone never changes the effect.
    rig.set(6000, "pc", json!({"state":"ON","effect":"Rainbow wave"}));
    rig.set(7000, "pc", json!({"state":"ON","brightness":100}));
    assert_eq!(rig.state("pc")["effect"], "Rainbow wave");
}

#[test]
fn icue_profile_effect_hands_one_light_back_with_a_fade() {
    let mut rig = Rig::started(config());
    rig.set(
        2000,
        "pc",
        json!({"state":"ON","color":{"r":200,"g":0,"b":0}}),
    );
    rig.clear();
    // The keyboard goes back to iCUE, the RAM stays painted.
    rig.set(
        3000,
        KBD_LIGHT,
        json!({"state":"ON","effect":"iCUE profile","transition":1}),
    );
    rig.tick(3500);
    let mid = rig.shown(KBD).unwrap()[0];
    assert_eq!((mid.r, mid.a), (200, 128), "cross-fade to the iCUE profile");
    rig.tick(4000);
    assert_eq!(rig.shown(KBD).unwrap(), vec![Rgba::TRANSPARENT; 4]);
    assert!(rig.shown(RAM).is_none(), "RAM untouched");
    assert!(
        !rig.calls().contains(&Call::Release),
        "RAM still needs the layer"
    );
    assert_eq!(
        rig.state(KBD_LIGHT),
        json!({"state":"ON","source":"icue","effect":"iCUE profile"})
    );
    assert_eq!(rig.state(RAM_LIGHT)["source"], "mqtt");
    assert_eq!(rig.last("icue/test/source").as_deref(), Some("mqtt"));
    // The colour was not forgotten.
    rig.set(5000, KBD_LIGHT, json!({"state":"ON"}));
    assert_eq!(rig.shown(KBD).unwrap()[0], opaque(200, 0, 0));

    // On the group light it releases everything, like "Use iCUE profile".
    rig.clear();
    rig.set(6000, "pc", json!({"state":"ON","effect":"iCUE profile"}));
    assert_eq!(rig.calls().last(), Some(&Call::Release));
    assert_eq!(rig.last("icue/test/source").as_deref(), Some("icue"));
    assert_eq!(
        rig.engine.snapshot(rig.at(6000)).group.effect,
        "iCUE profile"
    );
}

#[test]
fn session_retries_do_not_flap_and_device_count_drops_to_zero() {
    let mut rig = Rig::started(config());
    rig.input(2000, Input::SdkSession(SessionState::ConnectionLost));
    assert_eq!(rig.last("icue/test/device_count").as_deref(), Some("0"));
    rig.clear();
    // The SDK retries: connecting -> timeout -> connecting -> timeout ...
    rig.input(3000, Input::SdkSession(SessionState::Connecting));
    assert!(
        rig.published.0.borrow().is_empty(),
        "no state change per retry"
    );
    rig.input(4000, Input::SdkSession(SessionState::Timeout));
    assert_eq!(rig.last("icue/test/sdk_state").as_deref(), Some("timeout"));
    rig.clear();
    rig.input(5000, Input::SdkSession(SessionState::Connecting));
    rig.input(6000, Input::SdkSession(SessionState::Timeout));
    assert!(rig.published.0.borrow().is_empty());
    rig.input(7000, Input::SdkSession(SessionState::Connecting));
    rig.input(7100, Input::SdkSession(SessionState::Connected));
    assert_eq!(
        rig.last("icue/test/sdk_state").as_deref(),
        Some("connected")
    );
    assert_eq!(rig.last("icue/test/device_count").as_deref(), Some("2"));
}

#[test]
fn a_failed_device_listing_is_retried() {
    let mut rig = Rig::new(config());
    rig.backend.0.borrow_mut().fail_devices = true;
    rig.input(0, Input::MqttConnected);
    rig.input(0, Input::SdkSession(SessionState::Connected));
    rig.tick(500); // the scheduled second attempt fails as well
    assert!(
        rig.engine.next_deadline(rig.at(600)).is_some(),
        "another retry is pending"
    );
    rig.backend.0.borrow_mut().fail_devices = false;
    rig.tick(3000);
    assert_eq!(rig.engine.snapshot(rig.at(3000)).devices.len(), 2);
    assert_eq!(rig.last("icue/test/device_count").as_deref(), Some("2"));
}

// --- One light per fan / strip -------------------------------------------

const HUB: &str = "{44444444-dddd}";
const HUB_LIGHT: &str = "commander_44444444";
const FAN1: &str = "commander_44444444_ql_fan_1";
const FAN2: &str = "commander_44444444_ql_fan_2";
const STRIP: &str = "commander_44444444_led_strip";

/// A controller with two 3-LED fans and a 2-LED strip.
fn hub() -> BackendDevice {
    let mut d = device(HUB, "Commander", "fan_led_controller", 8);
    d.parts = vec![
        BackendPart {
            kind: "QL fan".into(),
            led_count: 3,
        },
        BackendPart {
            kind: "QL fan".into(),
            led_count: 3,
        },
        BackendPart {
            kind: "LED strip".into(),
            led_count: 2,
        },
    ];
    d
}

fn split_rig(split: bool) -> Rig {
    let mut cfg = config();
    if split {
        cfg.split_ids = vec![HUB.to_ascii_uppercase()];
    }
    let mut rig = Rig::new(cfg);
    rig.backend.0.borrow_mut().devices.push(hub());
    rig.input(0, Input::MqttConnected);
    rig.input(0, Input::SdkSession(SessionState::Connected));
    rig.tick(1000);
    rig
}

impl Rig {
    fn led(&self, device: &str, id: u32) -> Option<Rgba> {
        self.backend
            .0
            .borrow()
            .leds
            .get(&(device.to_string(), id))
            .copied()
    }

    fn discovery(&self, light: &str) -> Option<Value> {
        self.last(&format!("homeassistant/light/icue_test/{light}/config"))
            .filter(|p| !p.is_empty())
            .map(|p| serde_json::from_str(&p).unwrap())
    }
}

#[test]
fn a_controller_is_one_light_unless_it_is_split() {
    let rig = split_rig(false);
    assert!(rig.discovery(HUB_LIGHT).is_some());
    assert!(rig.discovery(FAN1).is_none());
    let snap = rig.engine.snapshot(rig.at(1000));
    let hub = snap.devices.iter().find(|d| d.id == HUB).unwrap();
    assert_eq!((hub.part_count, hub.split, hub.parts.len()), (3, false, 0));
    let kbd = snap.devices.iter().find(|d| d.id == KBD).unwrap();
    assert_eq!(kbd.part_count, 0, "a keyboard has no parts");
}

#[test]
fn a_split_controller_gets_one_light_per_part_plus_the_whole_device_light() {
    let rig = split_rig(true);
    for light in [HUB_LIGHT, FAN1, FAN2, STRIP] {
        assert!(rig.discovery(light).is_some(), "{light} is discovered");
        assert_eq!(
            rig.last(&format!("icue/test/{light}/availability"))
                .as_deref(),
            Some("online")
        );
        assert_eq!(rig.state(light)["source"], "icue");
    }
    let fan = rig.discovery(FAN2).unwrap();
    assert_eq!(fan["device"]["name"], "Commander QL fan 2");
    assert_eq!(fan["device"]["model"], "QL fan");
    assert_eq!(fan["unique_id"], "icue_test_44444444_dddd_ql_fan_2");
    // Each part is its own Home Assistant device below the controller.
    let hub = rig.discovery(HUB_LIGHT).unwrap();
    assert_eq!(fan["device"]["via_device"], hub["device"]["identifiers"][0]);
    assert_ne!(fan["device"]["identifiers"], hub["device"]["identifiers"]);
    assert_eq!(
        rig.discovery(STRIP).unwrap()["device"]["name"],
        "Commander LED strip"
    );
    // Still one SDK device.
    assert_eq!(rig.last("icue/test/device_count").as_deref(), Some("3"));
    let snap = rig.engine.snapshot(rig.at(1000));
    let view = snap.devices.iter().find(|d| d.id == HUB).unwrap();
    assert!(view.split);
    assert_eq!(view.led_count, 8);
    assert_eq!(
        view.parts.iter().map(|p| p.led_count).collect::<Vec<_>>(),
        vec![3, 3, 2]
    );
}

#[test]
fn a_part_is_painted_alone_and_the_others_keep_the_icue_profile() {
    let mut rig = split_rig(true);
    rig.set(
        2000,
        FAN2,
        json!({"state":"ON","color":{"r":0,"g":255,"b":0}}),
    );
    // Fan 2 owns LEDs 4..=6.
    for id in 4..=6 {
        assert_eq!(rig.led(HUB, id), Some(opaque(0, 255, 0)));
    }
    for id in [1, 2, 3, 7, 8] {
        assert_eq!(rig.led(HUB, id), None, "LED {id} was never touched");
    }
    assert_eq!(rig.state(FAN2)["color"], json!({"r":0,"g":255,"b":0}));
    assert_eq!(rig.state(FAN1)["source"], "icue");
    // The whole-device light is on because one part is lit.
    assert_eq!(rig.state(HUB_LIGHT)["source"], "mqtt");
    assert_eq!(rig.shown(KBD), None, "other devices are untouched");
}

#[test]
fn the_whole_device_light_of_a_split_controller_commands_every_part() {
    let mut rig = split_rig(true);
    rig.set(
        2000,
        FAN1,
        json!({"state":"ON","color":{"r":255,"g":0,"b":0}}),
    );
    rig.set(
        3000,
        HUB_LIGHT,
        json!({"state":"ON","color":{"r":0,"g":0,"b":255}}),
    );
    for id in 1..=8 {
        assert_eq!(rig.led(HUB, id), Some(opaque(0, 0, 255)));
    }
    for light in [HUB_LIGHT, FAN1, FAN2, STRIP] {
        assert_eq!(rig.state(light)["color"], json!({"r":0,"g":0,"b":255}));
    }
    rig.set(4000, HUB_LIGHT, json!({"state":"OFF"}));
    assert_eq!(rig.led(HUB, 8), Some(BLACK));
    assert_eq!(rig.state(STRIP)["state"], "OFF");
    assert_eq!(rig.state(HUB_LIGHT)["state"], "OFF");
    // One part back on: the whole-device light is on again.
    rig.set(5000, STRIP, json!({"state":"ON"}));
    assert_eq!(rig.state(HUB_LIGHT)["state"], "ON");
    assert_eq!(rig.led(HUB, 1), Some(BLACK));
    assert_eq!(rig.led(HUB, 7), Some(opaque(0, 0, 255)));
}

#[test]
fn the_pc_light_and_use_icue_profile_reach_every_part() {
    let mut rig = split_rig(true);
    rig.set(
        2000,
        "pc",
        json!({"state":"ON","color":{"r":10,"g":20,"b":30}}),
    );
    for id in 1..=8 {
        assert_eq!(rig.led(HUB, id), Some(opaque(10, 20, 30)));
    }
    assert_eq!(rig.state(FAN1)["source"], "mqtt");
    rig.input(3000, Input::UseIcueProfile);
    for id in 1..=8 {
        assert_eq!(rig.led(HUB, id), Some(Rgba::TRANSPARENT));
    }
    for light in [HUB_LIGHT, FAN1, FAN2, STRIP] {
        assert_eq!(rig.state(light)["source"], "icue");
    }
}

#[test]
fn splitting_at_run_time_keeps_what_is_shown_and_merging_removes_the_part_lights() {
    let mut rig = split_rig(false);
    rig.set(
        2000,
        HUB_LIGHT,
        json!({"state":"ON","color":{"r":255,"g":0,"b":0}}),
    );
    rig.clear();
    rig.input(
        3000,
        Input::SetDeviceSplit {
            device_id: HUB.into(),
            split: true,
        },
    );
    assert!(rig.engine.take_config_dirty());
    assert_eq!(rig.engine.config().split_ids, vec![HUB.to_string()]);
    assert_eq!(rig.state(FAN1)["color"], json!({"r":255,"g":0,"b":0}));
    assert_eq!(rig.state(HUB_LIGHT)["color"], json!({"r":255,"g":0,"b":0}));
    assert!(rig.discovery(STRIP).is_some());
    assert!(rig.discovery(HUB_LIGHT).is_some(), "the device light stays");
    rig.set(
        4000,
        FAN1,
        json!({"state":"ON","color":{"r":0,"g":255,"b":0}}),
    );
    assert_eq!(rig.led(HUB, 1), Some(opaque(0, 255, 0)));
    assert_eq!(rig.led(HUB, 4), Some(opaque(255, 0, 0)));

    rig.clear();
    rig.input(
        5000,
        Input::SetDeviceSplit {
            device_id: HUB.into(),
            split: false,
        },
    );
    assert!(rig.engine.config().split_ids.is_empty());
    // The part lights are removed from the broker and from Home Assistant.
    for light in [FAN1, FAN2, STRIP] {
        assert_eq!(
            rig.last(&format!("homeassistant/light/icue_test/{light}/config"))
                .as_deref(),
            Some("")
        );
        assert_eq!(
            rig.last(&format!("icue/test/{light}/state")).as_deref(),
            Some("")
        );
        assert_eq!(
            rig.last(&format!("icue/test/{light}/availability"))
                .as_deref(),
            Some("")
        );
    }
    // The whole device shows one state again (that of its first part).
    assert_eq!(rig.state(HUB_LIGHT)["color"], json!({"r":0,"g":255,"b":0}));
    for id in 1..=8 {
        assert_eq!(rig.led(HUB, id), Some(opaque(0, 255, 0)));
    }
}

#[test]
fn a_device_whose_parts_do_not_add_up_is_not_split() {
    let mut cfg = config();
    cfg.split_ids = vec![HUB.into()];
    let mut rig = Rig::new(cfg);
    let mut odd = hub();
    odd.parts.pop(); // 6 LEDs described, 8 present
    rig.backend.0.borrow_mut().devices.push(odd);
    rig.input(0, Input::MqttConnected);
    rig.input(0, Input::SdkSession(SessionState::Connected));
    rig.tick(1000);
    assert!(rig.discovery(HUB_LIGHT).is_some());
    assert!(rig.discovery(FAN1).is_none());
    let snap = rig.engine.snapshot(rig.at(1000));
    assert_eq!(
        snap.devices
            .iter()
            .find(|d| d.id == HUB)
            .unwrap()
            .part_count,
        0
    );
}

#[test]
fn excluding_a_split_controller_removes_all_its_lights() {
    let mut rig = split_rig(true);
    rig.set(2000, FAN1, json!({"state":"ON"}));
    rig.clear();
    rig.input(
        3000,
        Input::SetDeviceIncluded {
            device_id: HUB.into(),
            included: false,
        },
    );
    for id in 1..=3 {
        assert_eq!(rig.led(HUB, id), Some(Rgba::TRANSPARENT));
    }
    for light in [HUB_LIGHT, FAN1, FAN2, STRIP] {
        assert!(rig.discovery(light).is_none(), "{light} is removed");
        assert_eq!(
            rig.last(&format!("icue/test/{light}/state")).as_deref(),
            Some("")
        );
    }
}

#[test]
fn lights_can_be_renamed_and_the_name_goes_to_discovery_only() {
    let mut rig = split_rig(true);
    rig.input(
        2000,
        Input::SetLightName {
            key: format!("{HUB}#ql_fan_1"),
            name: "  Front fan  ".into(),
        },
    );
    rig.input(
        2000,
        Input::SetLightName {
            key: KBD.into(),
            name: "Desk keyboard".into(),
        },
    );
    assert!(rig.engine.take_config_dirty());
    assert_eq!(rig.discovery(FAN1).unwrap()["device"]["name"], "Front fan");
    assert_eq!(
        rig.discovery(KBD_LIGHT).unwrap()["device"]["name"],
        "Desk keyboard"
    );
    // Topics and unique ids do not follow the name.
    assert_eq!(
        rig.discovery(FAN1).unwrap()["command_topic"],
        format!("icue/test/{FAN1}/set")
    );
    assert_eq!(
        rig.discovery(KBD_LIGHT).unwrap()["unique_id"],
        "icue_test_11111111_aaaa"
    );
    let snap = rig.engine.snapshot(rig.at(2000));
    let hub = snap.devices.iter().find(|d| d.id == HUB).unwrap();
    assert_eq!(hub.parts[0].name, "Front fan");
    assert_eq!(hub.parts[0].default_name, "Commander QL fan 1");
    // An empty name restores the default.
    rig.input(
        3000,
        Input::SetLightName {
            key: KBD.into(),
            name: " ".into(),
        },
    );
    assert_eq!(rig.discovery(KBD_LIGHT).unwrap()["device"]["name"], "K70");
    assert_eq!(rig.engine.config().names.len(), 1);
}

#[test]
fn part_states_are_restored_on_start() {
    let mut rig = split_rig(true);
    rig.set(
        2000,
        FAN2,
        json!({"state":"ON","color":{"r":1,"g":2,"b":3}}),
    );
    let saved = rig.engine.persisted_state();
    assert!(saved.devices.contains_key(&format!("{HUB}#ql_fan_2")));

    let mut cfg = config();
    cfg.split_ids = vec![HUB.into()];
    let mut again = Rig::new(cfg);
    again.backend.0.borrow_mut().devices.push(hub());
    again.engine.set_restore(saved);
    again.input(0, Input::MqttConnected);
    again.input(0, Input::SdkSession(SessionState::Connected));
    again.tick(1000);
    assert_eq!(again.led(HUB, 5), Some(opaque(1, 2, 3)));
    assert_eq!(again.led(HUB, 1), None);
    assert_eq!(again.state(FAN2)["color"], json!({"r":1,"g":2,"b":3}));
}
