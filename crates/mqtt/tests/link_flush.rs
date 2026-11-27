//! Real-broker test: everything queued before `MqttLink::stop` must reach the
//! broker, and a clean stop must not trigger the last will.
//!
//! Broker settings come from the environment or `.env` in the workspace root;
//! without them the test is skipped.

use std::collections::HashMap;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use icue_mqtt::{MqttEvent, MqttLink, MqttSettings};

fn settings(client_id: &str) -> Option<MqttSettings> {
    let mut vars: HashMap<String, String> = std::env::vars().collect();
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.env");
    if let Ok(text) = std::fs::read_to_string(path) {
        for line in text.lines() {
            if let Some((key, value)) = line.split_once('=') {
                if !key.trim().starts_with('#') {
                    vars.entry(key.trim().to_string())
                        .or_insert_with(|| value.trim().to_string());
                }
            }
        }
    }
    Some(MqttSettings {
        host: vars.get("MQTT_HOST").filter(|h| !h.is_empty())?.clone(),
        port: vars
            .get("MQTT_PORT")
            .and_then(|p| p.parse().ok())
            .unwrap_or(1883),
        username: vars.get("MQTT_USERNAME").cloned().filter(|u| !u.is_empty()),
        password: vars.get("MQTT_PASSWORD").cloned().filter(|p| !p.is_empty()),
        tls: false,
        client_id: client_id.to_string(),
    })
}

fn connect(
    settings: MqttSettings,
    status: String,
    filters: Vec<String>,
) -> (MqttLink, mpsc::Receiver<MqttEvent>) {
    let (tx, rx) = mpsc::channel();
    let link = MqttLink::start(settings, status, filters, move |event| {
        let _ = tx.send(event);
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(MqttEvent::Connected) => return (link, rx),
            Ok(MqttEvent::Disconnected(reason)) => panic!("cannot connect: {reason}"),
            _ => assert!(Instant::now() < deadline, "connect timeout"),
        }
    }
}

fn collect(rx: &mpsc::Receiver<MqttEvent>, wait: Duration) -> HashMap<String, String> {
    let mut seen = HashMap::new();
    let deadline = Instant::now() + wait;
    while let Ok(event) = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        if let MqttEvent::Message { topic, payload } = event {
            seen.insert(topic, String::from_utf8_lossy(&payload).into_owned());
        }
    }
    seen
}

#[test]
fn queued_messages_are_delivered_before_a_clean_stop() {
    let unique = format!("{}-{}", std::process::id(), {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap();
        t.as_millis() % 1_000_000
    });
    let Some(base_settings) = settings(&format!("icue-test-flush-{unique}")) else {
        eprintln!("skipped: no MQTT_HOST in the environment or .env");
        return;
    };
    let base = format!("icue-test/flush-{unique}");
    let status = format!("{base}/status");
    const COUNT: usize = 60;

    let (link, _rx) = connect(base_settings.clone(), status.clone(), vec![]);
    for i in 0..COUNT {
        assert!(link.publish(&format!("{base}/item/{i}"), b"x", true));
    }
    // Stop immediately: the queue is still full at this point.
    link.stop(&[]);

    let (observer, rx) = connect(
        MqttSettings {
            client_id: format!("icue-test-flush-{unique}-observer"),
            ..base_settings
        },
        format!("{base}/observer-status"),
        vec![format!("{base}/#")],
    );
    let seen = collect(&rx, Duration::from_secs(2));
    let delivered = (0..COUNT)
        .filter(|i| seen.get(&format!("{base}/item/{i}")).map(String::as_str) == Some("x"))
        .count();

    // Clean up before asserting so a failure leaves nothing behind.
    for topic in seen.keys() {
        observer.publish(topic, b"", true);
    }
    observer.publish(&status, b"", true);
    std::thread::sleep(Duration::from_millis(500));
    observer.stop_with_status(&[], "");

    assert_eq!(
        delivered, COUNT,
        "all queued messages must reach the broker"
    );
    assert_eq!(
        seen.get(&status).map(String::as_str),
        Some("offline"),
        "clean stop publishes offline itself"
    );
}
