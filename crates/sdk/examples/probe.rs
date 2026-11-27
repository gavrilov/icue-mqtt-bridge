//! Development probe for real hardware.
//!
//! `cargo run -p icue-sdk --example probe -- list` lists devices.
//! `cargo run -p icue-sdk --example probe -- layers` runs a short experiment
//! that paints, reads colours back and always ends by releasing control.

use icue_sdk::{AccessLevel, LedColor, Sdk, SdkEvent, SessionState};
use std::sync::mpsc;
use std::thread::sleep;
use std::time::{Duration, Instant};

fn sample(sdk: &Sdk, label: &str, devices: &[(String, String, Vec<u32>)]) {
    println!("--- {label}");
    for (id, model, leds) in devices {
        let mut buf: Vec<LedColor> = leds
            .iter()
            .take(3)
            .map(|l| LedColor {
                id: *l,
                ..Default::default()
            })
            .collect();
        match sdk.get_led_colors(id, &mut buf) {
            Ok(()) => {
                let s: Vec<String> = buf
                    .iter()
                    .map(|c| format!("({},{},{},a{})", c.r, c.g, c.b, c.a))
                    .collect();
                println!("  {model:<28} {}", s.join(" "));
            }
            Err(e) => println!("  {model:<28} read error: {e}"),
        }
    }
}

fn paint(sdk: &Sdk, devices: &[(String, String, Vec<u32>)], r: u8, g: u8, b: u8, a: u8) {
    for (id, model, leds) in devices {
        let buf: Vec<LedColor> = leds
            .iter()
            .map(|l| LedColor { id: *l, r, g, b, a })
            .collect();
        let t = Instant::now();
        if let Err(e) = sdk.set_led_colors(id, &buf) {
            println!("  paint {model}: {e}");
        }
        let dt = t.elapsed();
        if dt > Duration::from_millis(20) {
            println!("  paint {model} took {dt:?}");
        }
    }
}

fn main() {
    let mode = std::env::args().nth(1).unwrap_or_else(|| "list".into());
    let sdk = Sdk::load_default().expect("load SDK");
    println!("dll: {}", sdk.dll_path().display());
    let (tx, rx) = mpsc::channel();
    sdk.connect(move |ev| {
        let _ = tx.send(ev);
    })
    .expect("connect");
    println!("subscribe before connected: {:?}", sdk.subscribe_events());
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut connected = false;
    while Instant::now() < deadline {
        match rx.recv_timeout(Duration::from_millis(500)) {
            Ok(SdkEvent::Session { state, details }) => {
                println!(
                    "session {:?} client {} server {} iCUE {}",
                    state, details.client, details.server, details.host
                );
                if state == SessionState::Connected {
                    connected = true;
                    break;
                }
            }
            Ok(other) => println!("event {other:?}"),
            Err(_) => {}
        }
    }
    if !connected {
        println!("not connected");
        return;
    }
    println!("subscribe after connected: {:?}", sdk.subscribe_events());
    sleep(Duration::from_millis(500));
    while let Ok(ev) = rx.try_recv() {
        println!("event {ev:?}");
    }
    let mut devices = Vec::new();
    for d in sdk.devices().expect("devices") {
        let pos = sdk.led_positions(&d.id).unwrap_or_default();
        let (minx, maxx) = pos
            .iter()
            .fold((f64::MAX, f64::MIN), |a, p| (a.0.min(p.x), a.1.max(p.x)));
        let (miny, maxy) = pos
            .iter()
            .fold((f64::MAX, f64::MIN), |a, p| (a.0.min(p.y), a.1.max(p.y)));
        println!(
            "{:<28} type {:<18} id {:<44} serial {:<4} leds {:>3} channels {} paintable {:>3} x[{:.0}..{:.0}] y[{:.0}..{:.0}] first ids {:x?}",
            d.model,
            d.device_type.as_str(),
            d.id,
            d.serial.len(),
            d.led_count,
            d.channel_count,
            pos.len(),
            minx, maxx, miny, maxy,
            pos.iter().take(4).map(|p| p.id).collect::<Vec<_>>()
        );
        for (channel, parts) in sdk
            .channel_devices(&d.id, d.channel_count)
            .iter()
            .enumerate()
        {
            let list: Vec<String> = parts
                .iter()
                .map(|p| format!("{} ({})", p.kind.label(), p.led_count))
                .collect();
            println!("    channel {channel}: {}", list.join(", "));
        }
        if mode == "leds" {
            // LED ids are `group << 16 | index`; show how each device's LEDs
            // are grouped and where the groups sit.
            let mut groups: std::collections::BTreeMap<u32, Vec<&icue_sdk::LedPosition>> =
                Default::default();
            for p in &pos {
                groups.entry(p.id >> 16).or_default().push(p);
            }
            for (group, leds) in groups {
                let idx: Vec<u32> = leds.iter().map(|p| p.id & 0xffff).collect();
                println!(
                    "    group {group:>2}: {:>3} leds, index {}..{}",
                    leds.len(),
                    idx.iter().min().unwrap(),
                    idx.iter().max().unwrap()
                );
                for p in leds {
                    println!("      {:>5} {:>8.1} {:>8.1}", p.id & 0xffff, p.x, p.y);
                }
            }
        }
        devices.push((
            d.id.clone(),
            d.model.clone(),
            pos.iter().map(|p| p.id).collect::<Vec<u32>>(),
        ));
    }
    if mode == "paintpart" {
        // `probe paintpart <device model substring> <part number>`: paints one
        // fan / strip green for two seconds on a layer above other clients,
        // reads it back and makes it transparent again.
        let model = std::env::args().nth(2).unwrap_or_default();
        let wanted: usize = std::env::args()
            .nth(3)
            .and_then(|n| n.parse().ok())
            .unwrap_or(1);
        for d in sdk.devices().expect("devices") {
            if !d.model.contains(&model) {
                continue;
            }
            let mut ids: Vec<u32> = sdk
                .led_positions(&d.id)
                .unwrap_or_default()
                .iter()
                .map(|p| p.id)
                .collect();
            ids.sort_unstable();
            let parts: Vec<_> = sdk
                .channel_devices(&d.id, d.channel_count)
                .into_iter()
                .flatten()
                .collect();
            let skip: usize = parts
                .iter()
                .take(wanted - 1)
                .map(|p| p.led_count as usize)
                .sum();
            let count = parts.get(wanted - 1).map_or(0, |p| p.led_count as usize);
            let mine: Vec<u32> = ids.iter().skip(skip).take(count).copied().collect();
            println!(
                "painting part {wanted} of {} ({} LEDs, ids {:x?}..{:x?})",
                d.model,
                mine.len(),
                mine.first(),
                mine.last()
            );
            let color = |a: u8| -> Vec<LedColor> {
                mine.iter()
                    .map(|id| LedColor {
                        id: *id,
                        r: 0,
                        g: 255,
                        b: 0,
                        a,
                    })
                    .collect()
            };
            println!("priority 210: {:?}", sdk.set_layer_priority(210));
            println!("paint: {:?}", sdk.set_led_colors(&d.id, &color(255)));
            sleep(Duration::from_secs(2));
            let mut all: Vec<LedColor> = ids
                .iter()
                .map(|id| LedColor {
                    id: *id,
                    ..Default::default()
                })
                .collect();
            println!("read: {:?}", sdk.get_led_colors(&d.id, &mut all));
            let green = |c: &LedColor| (c.r, c.g, c.b) == (0, 255, 0);
            let inside = all
                .iter()
                .filter(|c| mine.contains(&c.id) && green(c))
                .count();
            let outside = all
                .iter()
                .filter(|c| !mine.contains(&c.id) && green(c))
                .count();
            println!(
                "green inside the part: {inside} of {}, green outside: {outside}",
                mine.len()
            );
            println!("clear: {:?}", sdk.set_led_colors(&d.id, &color(0)));
            sleep(Duration::from_millis(500));
        }
    }
    if mode == "parts" {
        // Read-only: the colour of the first and last LED of every fan /
        // strip, to check lights that cover one part of a controller.
        for d in sdk.devices().expect("devices") {
            let mut ids: Vec<u32> = sdk
                .led_positions(&d.id)
                .unwrap_or_default()
                .iter()
                .map(|p| p.id)
                .collect();
            ids.sort_unstable();
            let mut rest = ids.as_slice();
            for (n, part) in sdk
                .channel_devices(&d.id, d.channel_count)
                .iter()
                .flatten()
                .enumerate()
            {
                let count = (part.led_count as usize).min(rest.len());
                let (mine, tail) = rest.split_at(count);
                rest = tail;
                let (Some(first), Some(last)) = (mine.first(), mine.last()) else {
                    continue;
                };
                let mut buf = [
                    LedColor {
                        id: *first,
                        ..Default::default()
                    },
                    LedColor {
                        id: *last,
                        ..Default::default()
                    },
                ];
                let shown = match sdk.get_led_colors(&d.id, &mut buf) {
                    Ok(()) => buf
                        .iter()
                        .map(|c| format!("({},{},{})", c.r, c.g, c.b))
                        .collect::<Vec<_>>()
                        .join(" "),
                    Err(e) => format!("read error: {e}"),
                };
                println!(
                    "  {:<20} part {:>2} {:<10} {shown}",
                    d.model,
                    n + 1,
                    part.kind.label()
                );
            }
        }
    }
    if mode == "read" {
        // Read-only: what the hardware shows right now (e.g. while the
        // bridge is running as another SDK client).
        sample(&sdk, "current colours", &devices);
    }
    if mode == "layers" {
        let w = Duration::from_millis(900);
        sample(&sdk, "baseline (iCUE profile)", &devices);
        println!(
            "request shared: {:?}",
            sdk.request_control(None, AccessLevel::Shared)
        );
        println!("priority 200: {:?}", sdk.set_layer_priority(200));
        paint(&sdk, &devices, 255, 0, 0, 255);
        sleep(w);
        sample(&sdk, "red opaque @200", &devices);
        paint(&sdk, &devices, 255, 0, 0, 128);
        sleep(w);
        sample(&sdk, "red alpha 128 @200", &devices);
        paint(&sdk, &devices, 255, 0, 0, 0);
        sleep(w);
        sample(&sdk, "red alpha 0 @200 (expect iCUE)", &devices);
        paint(&sdk, &devices, 0, 255, 0, 255);
        sleep(w);
        sample(&sdk, "green opaque @200", &devices);
        println!("priority 0: {:?}", sdk.set_layer_priority(0));
        sleep(w);
        sample(&sdk, "green opaque @0 (expect iCUE)", &devices);
        println!("priority 200: {:?}", sdk.set_layer_priority(200));
        sleep(w);
        sample(&sdk, "back @200 (expect green)", &devices);
        paint(&sdk, &devices, 0, 0, 0, 255);
        sleep(w);
        sample(&sdk, "black opaque @200 (expect dark)", &devices);
        println!("release_control(None): {:?}", sdk.release_control(None));
        sleep(w);
        sample(&sdk, "after release_control in shared mode", &devices);
        paint(&sdk, &devices, 0, 0, 0, 0);
        println!("priority 0: {:?}", sdk.set_layer_priority(0));
        sleep(w);
        sample(&sdk, "transparent + priority 0 (expect iCUE)", &devices);
        // Timing of a 30 fps style burst.
        println!("priority 200: {:?}", sdk.set_layer_priority(200));
        let t = Instant::now();
        for i in 0..30u32 {
            paint(&sdk, &devices, (i * 8) as u8, 0, 60, 255);
        }
        println!("30 frames on all devices took {:?}", t.elapsed());
        paint(&sdk, &devices, 0, 0, 0, 0);
        let _ = sdk.set_layer_priority(0);
    }
    println!("disconnect: {:?}", sdk.disconnect());
    while let Ok(ev) = rx.try_recv() {
        println!("event {ev:?}");
    }
}
