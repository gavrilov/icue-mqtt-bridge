//! Integration test of the MQTT contract against a real broker.
//!
//! The state machine runs with a fake lighting backend and the real broker
//! client. Broker settings come from the environment or from `.env` in the
//! workspace root (`MQTT_HOST`, `MQTT_PORT`, `MQTT_USERNAME`,
//! `MQTT_PASSWORD`). Without them the test is skipped, so CI stays green
//! without a broker.
//!
//! Everything happens below a unique test base topic (`icue-test/...`) with
//! its own client id and its own discovery prefix, so Home Assistant never
//! sees it, and all retained messages are removed at the end.

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use icue_core::engine::{
    BackendDevice, BackendError, BackendLed, Engine, EngineConfig, Input, LightingBackend,
    Publisher,
};
use icue_effects::Rgba;
use icue_ha::DiscoveryConfig;
use icue_mqtt::{MqttEvent, MqttLink, MqttSettings, Topics};
use icue_sdk::SessionState;

struct FakeBackend {
    painted: HashMap<String, Vec<Rgba>>,
}

impl LightingBackend for FakeBackend {
    fn devices(&mut self) -> Result<Vec<BackendDevice>, BackendError> {
        Ok(vec![BackendDevice {
            id: "{feedc0de-0000}".into(),
            model: "Test Strip".into(),
            device_type: "led_controller".into(),
            leds: (1..=3)
                .map(|i| BackendLed {
                    id: i,
                    x: f64::from(i),
                    y: 0.0,
                })
                .collect(),
            parts: vec![],
        }])
    }
    fn take_control(&mut self) -> Result<(), BackendError> {
        Ok(())
    }
    fn paint(&mut self, device_id: &str, _: &[u32], colors: &[Rgba]) -> Result<(), BackendError> {
        self.painted.insert(device_id.to_string(), colors.to_vec());
        Ok(())
    }
    fn release_control(&mut self) -> Result<(), BackendError> {
        Ok(())
    }
}

struct LinkPublisher(MqttLink);

impl Publisher for LinkPublisher {
    fn publish(&mut self, topic: &str, payload: &str, retain: bool) {
        self.0.publish(topic, payload.as_bytes(), retain);
    }
}

fn env_from_dotenv() -> HashMap<String, String> {
    let mut vars: HashMap<String, String> = std::env::vars().collect();
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.env");
    if let Ok(text) = std::fs::read_to_string(path) {
        for line in text.lines() {
            if let Some((key, value)) = line.split_once('=') {
                let key = key.trim();
                if !key.starts_with('#') && !key.is_empty() {
                    vars.entry(key.to_string())
                        .or_insert_with(|| value.trim().to_string());
                }
            }
        }
    }
    vars
}

fn broker_settings(client_id: &str) -> Option<MqttSettings> {
    let vars = env_from_dotenv();
    let host = vars.get("MQTT_HOST").filter(|h| !h.is_empty())?.clone();
    Some(MqttSettings {
        host,
        port: vars
            .get("MQTT_PORT")
            .and_then(|p| p.parse().ok())
            .unwrap_or(1883),
        username: vars.get("MQTT_USERNAME").cloned().filter(|u| !u.is_empty()),
        password: vars.get("MQTT_PASSWORD").cloned().filter(|p| !p.is_empty()),
        tls: vars.get("MQTT_TLS").is_some_and(|t| t == "true"),
        client_id: client_id.to_string(),
    })
}

/// A second, independent client that observes what the bridge publishes and
/// sends commands like any MQTT controller would.
struct Observer {
    link: MqttLink,
    rx: Receiver<MqttEvent>,
    seen: HashMap<String, String>,
}

impl Observer {
    fn connect(settings: MqttSettings, filters: Vec<String>) -> Self {
        let (tx, rx) = mpsc::channel();
        let status = format!("icue-test/observer/{}/status", settings.client_id);
        let link = MqttLink::start(settings, status, filters, move |event| {
            let _ = tx.send(event);
        });
        let observer = Self {
            link,
            rx,
            seen: HashMap::new(),
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match observer.rx.recv_timeout(Duration::from_millis(200)) {
                Ok(MqttEvent::Connected) => break,
                Ok(MqttEvent::Disconnected(reason)) => panic!("observer cannot connect: {reason}"),
                _ => assert!(Instant::now() < deadline, "observer connect timeout"),
            }
        }
        observer
    }

    fn pump(&mut self, wait: Duration) {
        let deadline = Instant::now() + wait;
        while let Ok(event) = self
            .rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            if let MqttEvent::Message { topic, payload } = event {
                self.seen
                    .insert(topic, String::from_utf8_lossy(&payload).into_owned());
            }
        }
    }

    /// Waits until `topic` carries a payload accepted by `check`.
    fn expect(&mut self, topic: &str, what: &str, check: impl Fn(&str) -> bool) -> String {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            if let Some(payload) = self.seen.get(topic) {
                if check(payload) {
                    return payload.clone();
                }
            }
            assert!(
                Instant::now() < deadline,
                "timeout waiting for {what} on {topic}; last payload: {:?}",
                self.seen.get(topic)
            );
            self.pump(Duration::from_millis(100));
        }
    }
}

#[test]
fn bridge_contract_against_the_real_broker() {
    let unique = format!("{}-{}", std::process::id(), {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap();
        t.as_millis() % 1_000_000
    });
    let client_id = format!("icue-test-{unique}");
    let Some(settings) = broker_settings(&client_id) else {
        eprintln!("skipped: no MQTT_HOST in the environment or .env");
        return;
    };
    let base = format!("icue-test/{unique}");
    let prefix = format!("icue-test/{unique}-discovery");
    let topics = Topics::new(&base);
    let cfg = EngineConfig {
        topics: topics.clone(),
        discovery: Some(DiscoveryConfig {
            prefix: prefix.clone(),
            client_id: client_id.clone(),
            device_name: "Contract Test".into(),
            sw_version: "test".into(),
        }),
        birth_topic: Some(format!("{base}-birth")),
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
    };

    let mut observer = Observer::connect(
        MqttSettings {
            client_id: format!("{client_id}-observer"),
            ..settings.clone()
        },
        vec![format!("{base}/#"), format!("{prefix}/#")],
    );

    // The bridge side: real link, state machine on this thread.
    let (tx, rx) = mpsc::channel::<Input>();
    let mut subscriptions = topics.subscriptions();
    subscriptions.push(format!("{base}-birth"));
    let link_tx = tx.clone();
    let link = MqttLink::start(settings, topics.status(), subscriptions, move |event| {
        let _ = link_tx.send(match event {
            MqttEvent::Connected => Input::MqttConnected,
            MqttEvent::Disconnected(reason) => Input::MqttDisconnected(reason),
            MqttEvent::Message { topic, payload } => Input::Mqtt { topic, payload },
        });
    });
    let backend = FakeBackend {
        painted: HashMap::new(),
    };
    let mut engine = Engine::new(backend, LinkPublisher(link), cfg);
    engine.handle(Input::SdkSession(SessionState::Connected), Instant::now());

    // Runs the engine for a while, like the runtime thread does.
    let run = |engine: &mut Engine<FakeBackend, LinkPublisher>, wait: Duration| {
        let deadline = Instant::now() + wait;
        while let Ok(input) = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            engine.handle(input, Instant::now());
        }
        engine.tick(Instant::now());
    };
    let light = "test_strip_feedc0de";
    let device = "{feedc0de-0000}";

    // 1. Availability, bridge state and discovery appear (all retained).
    run(&mut engine, Duration::from_secs(2));
    observer.expect(&topics.status(), "online", |p| p == "online");
    observer.expect(&topics.mqtt_control(), "ON", |p| p == "ON");
    observer.expect(&topics.source(), "icue", |p| p == "icue");
    observer.expect(&topics.sdk_state(), "connected", |p| p == "connected");
    observer.expect(&topics.device_count(), "1", |p| p == "1");
    observer.expect(&topics.light_state("pc"), "ON/icue", |p| {
        p.contains("\"state\":\"ON\"") && p.contains("\"source\":\"icue\"")
    });
    observer.expect(&topics.light_availability(light), "online", |p| {
        p == "online"
    });
    let node = format!("icue_{}", icue_mqtt::slug(&client_id));
    let discovery = observer.expect(
        &format!("{prefix}/light/{node}/pc/config"),
        "group discovery",
        |p| p.contains("\"schema\":\"json\""),
    );
    assert!(discovery.contains(&topics.light_set("pc")));
    observer.expect(
        &format!("{prefix}/light/{node}/{light}/config"),
        "device discovery",
        |p| p.contains("Test Strip"),
    );
    observer.expect(
        &format!("{prefix}/button/{node}/use_icue_profile/config"),
        "button discovery",
        |p| p.contains(&topics.use_icue_profile()),
    );

    // 2. A plain MQTT client turns the light on with a colour.
    observer.link.publish(
        &topics.light_set("pc"),
        br#"{"state":"ON","color":{"r":255,"g":64,"b":0},"brightness":200}"#,
        false,
    );
    run(&mut engine, Duration::from_secs(1));
    let state = observer.expect(&topics.light_state("pc"), "ON/mqtt", |p| {
        p.contains("\"source\":\"mqtt\"")
    });
    assert!(
        state.contains("\"brightness\":200") && state.contains("\"r\":255"),
        "{state}"
    );
    observer.expect(&topics.source(), "mqtt", |p| p == "mqtt");
    assert_eq!(engine.backend().painted[device][0].a, 255);
    assert_eq!(engine.backend().painted[device][0].r, 200);

    // 3. OFF makes it dark (opaque black), state OFF.
    observer
        .link
        .publish(&topics.light_set(light), b"OFF", false);
    run(&mut engine, Duration::from_secs(1));
    observer.expect(&topics.light_state(light), "OFF", |p| {
        p.contains("\"state\":\"OFF\"")
    });
    let px = engine.backend().painted[device][0];
    assert_eq!((px.r, px.g, px.b, px.a), (0, 0, 0, 255));

    // 4. Effect and effect speed.
    observer.link.publish(
        &topics.light_set("pc"),
        br#"{"state":"ON","effect":"Rainbow wave"}"#,
        false,
    );
    observer
        .link
        .publish(&topics.effect_speed_set(), b"80", false);
    run(&mut engine, Duration::from_secs(1));
    observer.expect(&topics.light_state("pc"), "effect", |p| {
        p.contains("Rainbow wave")
    });
    observer.expect(&topics.effect_speed_state(), "80", |p| p == "80");

    // 5. "Use iCUE profile" over MQTT: transparent, ON with source icue.
    observer
        .link
        .publish(&topics.use_icue_profile(), b"PRESS", false);
    run(&mut engine, Duration::from_secs(1));
    observer.expect(&topics.light_state("pc"), "ON/icue", |p| {
        p.contains("\"source\":\"icue\"")
    });
    observer.expect(&topics.source(), "icue", |p| p == "icue");
    assert!(engine.backend().painted[device].iter().all(|c| c.a == 0));

    // 6. With MQTT control off, commands change nothing.
    engine.handle(Input::SetMqttControl(false), Instant::now());
    run(&mut engine, Duration::from_millis(500));
    observer.expect(&topics.mqtt_control(), "OFF", |p| p == "OFF");
    observer
        .link
        .publish(&topics.light_set("pc"), br#"{"state":"OFF"}"#, false);
    run(&mut engine, Duration::from_secs(1));
    observer.pump(Duration::from_millis(500));
    assert!(observer.seen[&topics.light_state("pc")].contains("\"source\":\"icue\""));
    assert!(engine.backend().painted[device].iter().all(|c| c.a == 0));
    engine.handle(Input::SetMqttControl(true), Instant::now());

    // 7. The controller's birth message triggers a re-publish of discovery.
    observer.seen.clear();
    observer
        .link
        .publish(&format!("{base}-birth"), b"online", false);
    run(&mut engine, Duration::from_secs(1));
    observer.expect(
        &format!("{prefix}/light/{node}/pc/config"),
        "re-published discovery",
        |p| !p.is_empty(),
    );

    // 8. Clean stop publishes offline.
    engine.shutdown();
    let (_, LinkPublisher(link)) = engine.into_parts();
    link.stop(&[]);
    observer.expect(&topics.status(), "offline", |p| p == "offline");

    // 9. Clean up: remove every retained message the test created.
    observer.pump(Duration::from_millis(500));
    let retained: Vec<String> = observer
        .seen
        .iter()
        .filter(|(_, payload)| !payload.is_empty())
        .map(|(topic, _)| topic.clone())
        .collect();
    for topic in &retained {
        observer.link.publish(topic, b"", true);
    }
    // Also topics seen before the `seen` map was cleared in step 7.
    for topic in [
        topics.status(),
        topics.mqtt_control(),
        topics.source(),
        topics.sdk_state(),
        topics.device_count(),
        topics.effect_speed_state(),
        topics.light_state("pc"),
        topics.light_availability("pc"),
        topics.light_state(light),
        topics.light_availability(light),
    ] {
        observer.link.publish(&topic, b"", true);
    }
    for (component, object) in [
        ("light", "pc"),
        ("light", light),
        ("binary_sensor", "mqtt_control"),
        ("sensor", "source"),
        ("sensor", "sdk_state"),
        ("sensor", "device_count"),
        ("number", "effect_speed"),
        ("button", "use_icue_profile"),
    ] {
        observer.link.publish(
            &format!("{prefix}/{component}/{node}/{object}/config"),
            b"",
            true,
        );
    }
    observer.pump(Duration::from_secs(1));
    // An empty final status leaves no retained message of the observer.
    observer.link.stop_with_status(&[], "");
}
