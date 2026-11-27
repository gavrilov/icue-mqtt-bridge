//! Minimal MQTT command line client for testing the bridge with nothing but
//! the documented topics (a stand-in for `mosquitto_pub` / `mosquitto_sub`).
//!
//! Broker settings come from the environment: `MQTT_HOST`, `MQTT_PORT`,
//! `MQTT_USERNAME`, `MQTT_PASSWORD`.
//!
//! ```text
//! mqttcli pub <topic> <payload> [--retain]
//! mqttcli sub <filter> [seconds]      # prints "topic<TAB>payload"
//! mqttcli clear <filter> [seconds]    # removes retained messages below the filter
//! ```

use std::time::{Duration, Instant};

use rumqttc::{Client, Event, MqttOptions, Outgoing, Packet, QoS};

fn options(suffix: &str) -> MqttOptions {
    let host = std::env::var("MQTT_HOST").expect("MQTT_HOST");
    let port: u16 = std::env::var("MQTT_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(1883);
    let mut opts = MqttOptions::new(
        format!("icue-mqttcli-{suffix}-{}", std::process::id()),
        host,
        port,
    );
    opts.set_max_packet_size(256 * 1024, 256 * 1024);
    if let Ok(user) = std::env::var("MQTT_USERNAME") {
        opts.set_credentials(user, std::env::var("MQTT_PASSWORD").unwrap_or_default());
    }
    opts
}

fn collect(filter: &str, secs: f64) -> Vec<(String, String, bool)> {
    let (client, mut connection) = Client::new(options("sub"), 64);
    client
        .subscribe(filter, QoS::AtLeastOnce)
        .expect("subscribe");
    let deadline = Instant::now() + Duration::from_secs_f64(secs);
    let mut out = Vec::new();
    while Instant::now() < deadline {
        match connection.recv_timeout(Duration::from_millis(100)) {
            Ok(Ok(Event::Incoming(Packet::Publish(p)))) => out.push((
                p.topic.clone(),
                String::from_utf8_lossy(&p.payload).into_owned(),
                p.retain,
            )),
            Ok(Err(e)) => {
                eprintln!("mqtt error: {e}");
                std::process::exit(1);
            }
            _ => {}
        }
    }
    let _ = client.disconnect();
    out
}

fn publish(messages: &[(String, String, bool)]) {
    let (client, mut connection) = Client::new(options("pub"), 256);
    for (topic, payload, retain) in messages {
        client
            .publish(topic, QoS::AtLeastOnce, *retain, payload.as_bytes())
            .expect("publish");
    }
    client.disconnect().expect("disconnect");
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut disconnecting = false;
    while Instant::now() < deadline {
        match connection.recv_timeout(Duration::from_millis(200)) {
            // Keep reading until the broker closes the connection, so every
            // publish is processed before the socket goes away.
            Ok(Ok(Event::Outgoing(Outgoing::Disconnect))) => disconnecting = true,
            Ok(Err(_)) if disconnecting => return,
            Ok(Err(e)) => {
                eprintln!("mqtt error: {e}");
                std::process::exit(1);
            }
            _ => {}
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let secs = |i: usize| args.get(i).and_then(|s| s.parse().ok()).unwrap_or(2.0);
    match args.first().map(String::as_str) {
        Some("pub") if args.len() >= 3 => {
            let retain = args.iter().any(|a| a == "--retain");
            publish(&[(args[1].clone(), args[2].clone(), retain)]);
        }
        Some("sub") if args.len() >= 2 => {
            for (topic, payload, retained) in collect(&args[1], secs(2)) {
                println!(
                    "{topic}\t{payload}{}",
                    if retained { "\t(retained)" } else { "" }
                );
            }
        }
        Some("clear") if args.len() >= 2 => {
            let found = collect(&args[1], secs(2));
            let clear: Vec<_> = found
                .iter()
                .filter(|(_, payload, retained)| *retained && !payload.is_empty())
                .map(|(topic, _, _)| (topic.clone(), String::new(), true))
                .collect();
            publish(&clear);
            println!("cleared {} retained message(s)", clear.len());
        }
        _ => {
            eprintln!("usage: mqttcli pub <topic> <payload> [--retain] | sub <filter> [seconds] | clear <filter> [seconds]");
            std::process::exit(2);
        }
    }
}
