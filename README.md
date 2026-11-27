# icue-mqtt-bridge

[![CI](https://github.com/gavrilov/icue-mqtt-bridge/actions/workflows/ci.yml/badge.svg)](https://github.com/gavrilov/icue-mqtt-bridge/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/gavrilov/icue-mqtt-bridge)](https://github.com/gavrilov/icue-mqtt-bridge/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

A small Windows tray program that lets any MQTT controller - Home Assistant first of all - control Corsair RGB lighting through the **official iCUE SDK**, while iCUE keeps running and keeps doing everything else (fan curves, pump, temperatures, profiles).

The PC lighting becomes a normal MQTT light: colour, brightness, transitions and effects, it follows Adaptive Lighting and scenes, and it goes dark when the home turns all lights off. You decide in the app whether MQTT controllers may touch the lighting at all.

Not affiliated with Corsair. iCUE is a trademark of Corsair Memory, Inc.

## What it does

- One light per iCUE device (keyboard, RAM, fan/LED controllers, cooler, mouse, ...) plus one **PC** group light that drives all of them.
- Optionally one light per fan, strip or memory module of a controller, the way iCUE shows them (see [One light per fan or strip](#one-light-per-fan-or-strip)).
- Each light: on/off, RGB colour, brightness, `transition`, and effects rendered by the bridge at about 30 fps: Static, Breathing, Color cycle, Rainbow wave, Color wave, Candle, Notify (flash N times, then return to the previous state), Sunrise (deep red to warm white over a configurable time).
- **OFF means dark**: the bridge paints black on its layer. **Use iCUE profile** hands the lighting back to iCUE.
- **Allow MQTT control** toggle (window and tray). When it is off, no MQTT controller can change the lighting.
- Generic MQTT contract (below). Home Assistant gets zero-config support through MQTT discovery, but nothing depends on Home Assistant.
- Tray icon, small settings window, rolling log, start at logon, single exe.

## What it does not do

- No fan, pump or temperature control, no iCUE profile switching, no per-LED control from MQTT (effects use per-LED colours internally).
- No OpenRGB, SignalRGB, raw USB/HID or reverse-engineered protocols: only the iCUE SDK. iCUE must be running.
- It cannot see what you change inside iCUE (see [Changes made inside iCUE](#changes-made-inside-icue)).
- Windows 10/11 x64 only.

## iCUE setup

1. Install **iCUE 5** and let it run (it normally starts with Windows).
2. In iCUE open **Settings** and enable the **iCUE SDK** (third-party control). If it is off, the bridge shows `connection refused`.
3. For every device that should be controllable, switch **Device Memory Mode** off. It is the hardware-lighting mode, and iCUE is reported not to expose a device to SDK clients while it is on (not tested here: all devices on the test PC had it off). Fan curves stay in iCUE either way.
4. Run iCUE and the bridge with the same rights. If iCUE runs normally, do not start the bridge "as Administrator" (the SDK requires identical access rights on both sides).

## Install

1. Download `icue-mqtt-bridge_<version>_x64-setup.exe` (installer) or `icue-mqtt-bridge-portable.exe` from the [latest release](https://github.com/gavrilov/icue-mqtt-bridge/releases/latest). `SHA256SUMS.txt` next to them lists the checksums. The files are not code-signed, so Windows SmartScreen may ask for confirmation. Both contain the same single exe.
2. Get the iCUE SDK DLL (one time):

   ```powershell
   icue-mqtt-bridge fetch-sdk
   ```

   This downloads the official SDK release from Corsair's GitHub, checks the SHA-256 and the Corsair signature of `iCUESDK.x64_2019.dll` and stores it in `%LOCALAPPDATA%\icue-mqtt-bridge\sdk`. Offline: download the [SDK release zip](https://github.com/CorsairOfficial/cue-sdk/releases) yourself and run `icue-mqtt-bridge fetch-sdk --from <zip>`, or copy `redist\x64\iCUESDK.x64_2019.dll` next to the exe.

   Why is it not bundled? The SDK's licence (end of the [SDK documentation](https://corsairofficial.github.io/cue-sdk/)) grants a non-transferable licence to *use* the SDK and does not grant redistribution, so this project ships without the DLL and fetches it from Corsair on your machine.
3. Start `icue-mqtt-bridge`. A tray icon appears and the window opens. On the **MQTT** tab enter the broker host, port, user and password, press **Test connection**, then **Save**.
4. Optional: tick **Start at logon** on the MQTT tab (or run `icue-mqtt-bridge install`).

Check everything without changing anything:

```powershell
icue-mqtt-bridge doctor | more
```

`doctor` lists the devices with their LED counts and tries a broker login. (The exe is a GUI program, so pipe its output or the shell prompt returns before the text appears.)

## The app

- **Tray**: status line, Open, Allow MQTT control (check mark), Use iCUE profile, Open log, Quit. Closing the window keeps the bridge running in the tray and frees the window's memory (the WebView2 processes exit); only the small bridge process stays.
- **Control**: Allow MQTT control, Use iCUE profile, and a light panel (colour, brightness, effect, effect speed). The light panel acts exactly like an MQTT command and is published back, so controllers stay in sync. It is disabled while MQTT control is off.
- **Devices**: SDK devices with LED counts and an include checkbox. Excluded devices stay under iCUE and get no light.
- **Lights**: the lights offered over MQTT. Give each one a name (sent to Home Assistant instead of the model name), and tick **One light per part** on a controller to get a light for each fan or strip.
- **MQTT**: broker settings, discovery settings, Test connection. Saving reconnects without restarting.
- **About**: version, git commit and date, build date, repository, config and log locations.

## Command line

```text
icue-mqtt-bridge [--config <path>] [command]

  run            tray application (default); --minimized starts hidden, --headless runs without tray
  doctor         check iCUE SDK and broker login, list devices; changes nothing
  install        start at logon (Task Scheduler entry for the current user)
  uninstall      remove the logon task
  set-password   store the broker password in Windows Credential Manager
  fetch-sdk      download the iCUE SDK DLL from Corsair's official release (--from <zip> for offline use)
  quit           ask the running bridge to release SDK control and exit
```

## Configuration

`%APPDATA%\icue-mqtt-bridge\config.toml` (override with `--config`). Every key is optional.

```toml
[mqtt]
host = "192.168.1.10"
port = 1883
username = "icue_bridge"
tls = false                 # true: TLS with the Windows certificate store as trust roots
client_id = "icue-mqtt-bridge"
base_topic = ""             # empty = icue/<client_id>

[homeassistant]
discovery = true            # optional layer; the MQTT contract works without it
discovery_prefix = "homeassistant"
birth_topic = "homeassistant/status"
device_name = "PC"          # name of the bridge device and the group light

[lighting]
allow_mqtt_control = true
fps = 30
restore_on_start = false    # re-apply the last MQTT lighting state when the bridge starts
default_transition = 0.3    # seconds, for commands without "transition"
effect_speed = 50           # 1..100
sunrise_minutes = 15.0
notify_flashes = 3
layer_priority = 200        # SDK layer while painting (iCUE itself uses 127)
excluded_device_ids = []    # SDK device ids, see `doctor`
excluded_device_types = []  # e.g. ["headset", "mouse"]
split_device_ids = []       # SDK device ids of controllers that get one light per fan / strip

[lighting.light_names]      # names for Home Assistant, set on the Lights tab
"{751e73bf-c6e7-4b1a-b28a-cbec38945b09}" = "Case fans"
"{751e73bf-c6e7-4b1a-b28a-cbec38945b09}#ql_fan_1" = "Front fan, top"
```

Device type names: `keyboard`, `mouse`, `mousemat`, `headset`, `headset_stand`, `fan_led_controller`, `led_controller`, `memory_module`, `cooler`, `motherboard`, `graphics_card`, `touchbar`, `game_controller`. iCUE decides the type; an "ELITE LCD Cooler" for example reports `led_controller`, so check with `doctor`.

**The password is never in this file.** It is stored in Windows Credential Manager (generic credential `icue-mqtt-bridge:mqtt:<user>@<host>`), written by the MQTT tab or by:

```powershell
icue-mqtt-bridge set-password                      # prompts
"secret" | icue-mqtt-bridge set-password --password-stdin
```

For development and CI the environment variable `ICUE_MQTT_BRIDGE_PASSWORD` overrides the stored password.

Logs: `%LOCALAPPDATA%\icue-mqtt-bridge\logs\icue-mqtt-bridge.<date>.log` (one file per day, 14 kept). Set `ICUE_MQTT_BRIDGE_LOG=debug` for more detail.

## MQTT contract

Everything lives below the base topic (default `icue/<client_id>`). `<light_id>` is `pc` for the group light or `<model>_<first 8 hex digits of the SDK device id>` for a device, e.g. `k70_rgb_tkl_champion_series_8c95084a` (`doctor` prints them).

| Topic | Direction | Retained | Payload |
| --- | --- | --- | --- |
| `<base>/status` | out | yes | `online` / `offline` (also the last will) |
| `<base>/<light_id>/set` | in | - | light command, see below |
| `<base>/<light_id>/state` | out | yes | light state, see below |
| `<base>/<light_id>/availability` | out | yes | `online` / `offline` (offline while iCUE is not connected or the device is unplugged) |
| `<base>/mqtt_control` | out | yes | `ON` / `OFF`: whether MQTT controllers may control the lighting (read-only; changed in the app) |
| `<base>/source` | out | yes | `mqtt` / `icue`: who is painting |
| `<base>/use_icue_profile` | in | - | any payload: hand the lighting back to iCUE |
| `<base>/effect_speed/set` | in | - | number 1..100 |
| `<base>/effect_speed/state` | out | yes | number 1..100 |
| `<base>/sdk_state` | out | yes | `connected`, `connecting`, `timeout`, `connection_refused`, `connection_lost`, `closed` |
| `<base>/device_count` | out | yes | number of devices iCUE reports |

**Commands** follow the Home Assistant MQTT JSON light schema. All fields are optional; the plain payloads `ON` and `OFF` are accepted too.

```json
{"state": "ON", "color": {"r": 255, "g": 0, "b": 0}, "brightness": 128, "effect": "Breathing", "transition": 2}
```

- `state`: `ON` / `OFF`. OFF paints black (dark).
- `brightness`: 0..255. `transition`: fade time in seconds (cross-fades, also from and to the iCUE profile).
- `effect`: `Static`, `Breathing`, `Color cycle`, `Rainbow wave`, `Color wave`, `Candle`, `Notify`, `Sunrise`, or `iCUE profile`.
  - `Notify` flashes in the given colour (default 3 times) and returns to whatever was shown before, including the iCUE profile. Home Assistant's `flash` option does the same.
  - `iCUE profile` is a pseudo effect: it hands *this* light back to iCUE. Lights also report it while iCUE is in charge.
  - A colour without an effect switches Rainbow wave, Color cycle, Candle and Sunrise back to Static (they ignore the selected colour); Breathing and Color wave keep running in the new colour.

**State**:

```json
{"state": "ON", "source": "mqtt", "color_mode": "rgb", "color": {"r": 255, "g": 0, "b": 0}, "brightness": 128, "effect": "Breathing"}
{"state": "OFF", "source": "mqtt", "color_mode": "rgb", "color": {"r": 255, "g": 0, "b": 0}, "brightness": 128, "effect": "Static"}
{"state": "ON", "source": "icue", "effect": "iCUE profile"}
```

The state reflects what is shown: the bridge's colour and effect when the source is `mqtt`, `ON` with source `icue` while the iCUE profile is visible, `OFF` when the bridge paints black.

Plain MQTT clients work with nothing else:

```bash
mosquitto_pub -h broker -u user -P pass -t icue/icue_mqtt_bridge/pc/set -m '{"state":"ON","color":{"r":0,"g":120,"b":255}}'
mosquitto_pub -h broker -u user -P pass -t icue/icue_mqtt_bridge/pc/set -m OFF
mosquitto_pub -h broker -u user -P pass -t icue/icue_mqtt_bridge/use_icue_profile -m x
mosquitto_sub -h broker -u user -P pass -t 'icue/icue_mqtt_bridge/#' -v
```

### One light per fan or strip

A fan/LED controller, an AIO cooler or a memory kit is one SDK device, but iCUE knows what is plugged into it. With **One light per part** ticked on the Lights tab (or the device id listed in `split_device_ids`) every part gets its own light next to the light of the whole device:

| Light | `<light_id>` |
| --- | --- |
| whole device | `commander_core_xt_751e73bf` |
| a part | `commander_core_xt_751e73bf_ql_fan_1`, `..._ll_fan_2`, `..._8_led_fan_3`, `elite_lcd_cooler_abfe1c2d_pump`, ... |

- The parts are what iCUE reports for the controller's channels (`QL fan`, `LL fan`, `8-LED fan`, `LED strip`, `Pump`, `DRAM`, ...), numbered per kind in channel order. The order is the order of the ports, so iCUE's lighting setup for the controller must be right.
- A part light has the same commands and state as any other light. Effects with a spatial pattern run inside the part.
- The whole-device light commands all its parts. It is ON when any part is lit or shows the iCUE profile, and OFF only when all are dark.
- A device is only split when the part sizes add up to its LED count; otherwise it stays one light.
- Names typed on the Lights tab go to Home Assistant discovery only. Light ids, topics and unique ids never change with a name.

### Control semantics

- **On start** iCUE stays in charge: lights report `ON` with source `icue` until the first command (unless `restore_on_start` is set).
- **ON / colour / brightness / effect**: the bridge requests (shared) control and paints on a layer above iCUE.
- **OFF**: the bridge paints black and keeps the layer, so the iCUE profile does not show through.
- **Use iCUE profile** (window, tray, button entity, `<base>/use_icue_profile`): the layer is released, the iCUE profile is visible, lights report `ON` with source `icue`. The next command takes over again.
- **Allow MQTT control off**: SDK control is released completely, commands are ignored (logged, and the unchanged state is published again), `<base>/mqtt_control` is `OFF`. Turning it back on changes nothing until the next command.
- Exiting the bridge always releases SDK control first.

### Changes made inside iCUE

The SDK has no event for "the user switched profile / changed or re-enabled lighting in iCUE", and reading LED colours (`CorsairGetLedColors`) returns the final blended colour, which is exactly the bridge's own colour while it paints. A client therefore **cannot detect** what happens below its layer, and this bridge does not pretend to. While an MQTT controller is painting, changes in iCUE are not visible; use **Use iCUE profile** (or the `iCUE profile` effect) to show the iCUE profile, and the bridge reports `ON` / source `icue`.

## Home Assistant

With the MQTT integration set up and discovery enabled (the default), the bridge appears as a device named **PC** with:

- `light.pc` - the group light (most automations use this one),
- `binary_sensor.pc_mqtt_control_allowed`, `sensor.pc_lighting_source` (`mqtt` / `icue`),
- `number.pc_effect_speed`, `button.pc_use_icue_profile`,
- diagnostics: `sensor.pc_sdk_session_state`, `sensor.pc_devices`,

and one device per Corsair device with its own light, e.g. `light.k70_rgb_tkl_champion_series`. Each fan or strip of a split controller is a device of its own as well ("connected via" its controller), e.g. `light.commander_core_xt_ql_fan_1`. A name set on the Lights tab becomes the device name; Home Assistant keeps the entity id it created first. No custom integration is involved; everything is the built-in MQTT integration.

Make the PC red while an `input_boolean` is on, and give it back to iCUE afterwards:

```yaml
automation:
  - alias: "PC lighting: red while sleep mode is on"
    triggers:
      - trigger: state
        entity_id: input_boolean.sleep_mode
        to: "on"
    actions:
      - action: light.turn_on
        target:
          entity_id: light.pc
        data:
          rgb_color: [255, 0, 0]
          brightness_pct: 20
          transition: 3

  - alias: "PC lighting: back to the iCUE profile"
    triggers:
      - trigger: state
        entity_id: input_boolean.sleep_mode
        to: "off"
    actions:
      - action: button.press
        target:
          entity_id: button.pc_use_icue_profile
```

Use the PC light in a light group (it then follows "all lights off", scenes and Adaptive Lighting like any other light):

```yaml
light:
  - platform: group
    name: Office lights
    entities:
      - light.desk_lamp
      - light.ceiling
      - light.pc
```

Flash the PC as a notification without disturbing what it shows:

```yaml
action: light.turn_on
target:
  entity_id: light.pc
data:
  effect: Notify
  rgb_color: [255, 160, 0]
```

## Why a tray program and not a Windows service

The iCUE SDK talks to the iCUE process of the logged-in user. The SDK documentation says the client must run with the same access rights as iCUE, that the session is lost while the workstation is locked (`CSS_ConnectionLost` on Win+L, back to `CSS_Connected` on unlock) and that it does not work over RDP - all properties of an interface bound to the interactive user session. A Windows service runs in session 0, outside that session, and cannot reach iCUE. The documentation does not mention services explicitly, and this was not tested (it needs administrator rights); the bridge is therefore a per-user background program started by a Task Scheduler logon task that runs in the user's session without elevation.

## Troubleshooting

| Symptom | What to check |
| --- | --- |
| `iCUESDK.x64_2019.dll was not found` | Run `icue-mqtt-bridge fetch-sdk`. |
| SDK state `connection_refused` | Enable the SDK in iCUE settings. |
| SDK state `timeout` | iCUE is not running in this user session, or it runs with different rights (administrator vs normal). |
| A device is missing | Switch Device Memory Mode off for it in iCUE; run `doctor`. |
| Lights are `unavailable` in Home Assistant | The bridge is not running (tray icon), iCUE is not connected, or the device is unplugged. |
| `broker rejected the login` | Wrong user or password; enter it again on the MQTT tab or run `set-password`. |
| Commands do nothing | "Allow MQTT control" is off (`binary_sensor.pc_mqtt_control_allowed`), or the device is excluded. |
| Lights stay dark after "all lights off" | Intended: OFF is dark. Press **Use iCUE profile** or turn the light on. |
| The PC shows the bridge's colour although you changed iCUE | The bridge paints above iCUE; use **Use iCUE profile**. |
| Session lost while the screen is locked | Normal SDK behaviour; the bridge repaints after unlock. |

The log (`Open log` in the tray) records connects, commands and a heartbeat every 15 minutes.

## Building

Requirements: Rust (stable, MSVC toolchain), Node.js (for the TypeScript window), WebView2 (part of Windows 10/11).

```powershell
cargo build --release            # -> target\release\icue-mqtt-bridge.exe (single exe)
npx @tauri-apps/cli@2 build      # the same exe plus the NSIS installer
cargo fmt --all --check; cargo clippy --workspace --all-targets -- -D warnings; cargo test --workspace
```

`cargo build` runs `ui/build.mjs` (plain `tsc`, no bundler) through `app/build.rs` and embeds the result. The About tab shows the version from Cargo and the git commit, commit date and build date embedded by `app/build.rs`.

Tests that need a real broker read `MQTT_HOST`, `MQTT_PORT`, `MQTT_USERNAME`, `MQTT_PASSWORD` from the environment or from `.env` in the repository root, use their own `icue-test/...` topics and client ids, remove their retained messages afterwards, and skip themselves when no broker is configured.

Development helpers: `cargo run -p icue-cli --example devcli -- doctor` (console build of the CLI), `cargo run -p icue-sdk --example probe -- read` (what the hardware shows), `cargo run -p icue-mqtt --example mqttcli -- sub 'icue/#'` (a minimal MQTT client).

### Workspace

| Crate | Purpose |
| --- | --- |
| `crates/sdk` (`icue-sdk`) | FFI bindings and safe wrapper for the iCUE SDK v4 |
| `crates/effects` (`icue-effects`) | effect renderers, pure functions |
| `crates/mqtt` (`icue-mqtt`) | topic contract, payloads, broker client |
| `crates/ha` (`icue-ha`) | Home Assistant discovery payloads |
| `crates/core` (`icue-core`) | state machine, config, Credential Manager, runtime |
| `crates/cli` (`icue-cli`) | command line |
| `app` (`icue-mqtt-bridge`) | Tauri 2 app: tray, window, commands |
| `ui` | window frontend, vanilla TypeScript |

### SDK bindings

The bindings in `crates/sdk/src/ffi.rs` are written by hand from `iCUESDK.h`: the lighting part of the API is 13 functions and a few plain structs, the header has been stable since 2023, and hand-written bindings avoid a libclang requirement (`bindgen`) on every build machine. A test pins the struct layouts. The DLL is loaded at run time (`libloading`) so the app can start and explain what is missing when the DLL is not there.

More background: [docs/decisions.md](docs/decisions.md) (design choices and measured SDK behaviour) and [docs/friction-log.md](docs/friction-log.md) (what was unclear in the SDK documentation and the tooling).

### Releases

Pushing a tag `v<version>` (matching the version in `Cargo.toml`) makes the CI workflow build the installer and the portable exe and attach them, with `SHA256SUMS.txt`, to a GitHub release.

## License

MIT, see [LICENSE](LICENSE). The iCUE SDK is Corsair's software under Corsair's licence and is not part of this repository.
