# Decisions

Design choices and the reasons for them, in particular where the iCUE SDK behaves differently from what its documentation suggests. Newest at the bottom.

## Hand-written FFI bindings, DLL loaded at run time

- The lighting part of `iCUESDK.h` is 13 functions and a handful of plain structs, and the header has not changed since November 2023. Hand-written bindings (`crates/sdk/src/ffi.rs`) avoid a libclang build dependency (`bindgen`) on every developer machine and in CI. A unit test pins the struct sizes.
- The DLL is loaded with `libloading` instead of being linked through the import library, so the app starts and shows a clear message when the DLL is missing.

## The SDK DLL is not bundled

The SDK EULA (last section of the SDK documentation) grants a "nonexclusive, nontransferable" licence "to use the Software" and says "You may not transfer or assign all or any portion of the Software ... to any other person". There is no redistribution grant, so the repository, the installer and the portable exe do **not** contain `iCUESDK.x64_2019.dll`. `icue-mqtt-bridge fetch-sdk` downloads the official release zip from Corsair's GitHub on the user's machine, verifies the SHA-256 of the DLL and stores it in `%LOCALAPPDATA%\icue-mqtt-bridge\sdk`. The DLL is also found next to the exe.

## Shared mode with a high layer priority; "release" means transparent LEDs

Measured on iCUE 5.48.58 (SDK server 4.0.19) with `crates/sdk/examples/probe.rs`, reading colours back with `CorsairGetLedColors`:

| Action | Result |
| --- | --- |
| Opaque colour on layer priority 200 | Shown as painted |
| Alpha 128 on layer 200 | True 50 % blend with the iCUE profile |
| Alpha 0 on layer 200 | iCUE profile fully visible |
| Opaque colour, then `CorsairSetLayerPriority(0)` | A mix of both layers (not a clean hand-back) |
| `CorsairReleaseControl(NULL)` in shared mode | Colours stay (the docs only promise clearing for exclusive clients) |
| `CorsairDisconnect` | iCUE profile visible |

So the bridge stays a *shared* client (iCUE and other SDK clients keep working), paints on layer 200, and hands lighting back by painting alpha 0 on every LED and then calling `CorsairReleaseControl(NULL)`. Because alpha is per LED, each device can be handed back or taken over separately, and transitions from/to the iCUE profile are real cross-fades.

`CorsairRequestControl(NULL, CAL_Shared)` is called when the bridge takes over. The docs say it is not needed in shared mode; it is kept because it is harmless and makes the intent explicit in iCUE's SDK log.

## Changes made inside iCUE cannot be detected

There is no SDK event for "profile changed" or "lighting re-enabled", and `CorsairGetLedColors` returns the final blended colour, which is exactly the bridge's own colour while it paints opaque. Nothing is faked: the bridge relies on the "Use iCUE profile" action.

## Credential Manager through the Win32 API, not the `keyring` crate

The `keyring` crate would be the usual choice. Version 4 pulls a large cross-platform dependency tree; the bridge needs exactly `CredWriteW`, `CredReadW` and `CredDeleteW`, which `windows-sys` (already a dependency) provides. The credential is a generic credential named `icue-mqtt-bridge:mqtt:<user>@<host>`. `ICUE_MQTT_BRIDGE_PASSWORD` overrides it for development and CI and is never stored.

## One exe: GUI subsystem with console attach

The exe is built for the Windows GUI subsystem so that no console window flashes at logon. CLI commands attach to the parent console. Consequence: an interactive shell does not wait for the process, so output appears after the next prompt (pipe the output, e.g. `doctor | more`). `set-password` reads from a pipe when there is one and otherwise prompts in the attached (or a new) console.

## Per-light sources and an extra availability topic

Because alpha is per LED (see "Shared mode" above), each device has its own source: commanding only the keyboard leaves the other devices on the iCUE profile. `<base>/source` is `mqtt` as soon as any included device is painted by the bridge. The group light is ON when any device is lit or shows the iCUE profile, and OFF only when every device is dark.

Besides the bridge-wide availability topic (`<base>/status`), lights use `<base>/<light_id>/availability` so a single unplugged device, or iCUE being away, can make lights unavailable while the bridge-level entities (SDK session state, device count) stay available and explain why.

## "iCUE profile" pseudo effect

Lights report `effect: "iCUE profile"` while iCUE is in charge, and the effect list contains it. Selecting it hands that one light back to iCUE (with the command's `transition`). Reasons: the state then tells the truth about what is shown, Home Assistant scenes that snapshot a light restore "iCUE profile" correctly, and a controller can release a single device without the bridge-level "Use iCUE profile" action.

## A colour command leaves effects that ignore the colour

Rainbow wave, Color cycle, Candle and Sunrise do not use the selected colour. A command with `color` and without `effect` switches them to Static; otherwise picking a colour (or Adaptive Lighting adjusting it) would have no visible result. Breathing and Color wave keep running in the new colour. Home Assistant's `flash` option maps to Notify.

## Notify is an overlay

Notify does not replace the light's state: it flashes on top of whatever is shown (a colour, an effect, darkness or the iCUE profile) and then returns to it. Its level never drops below 50 % so an alert is visible on a dimmed light.

## UI controls obey "Allow MQTT control"

The colour / brightness / effect controls in the window act exactly like an MQTT command. With MQTT control off they are therefore disabled as well: off means "lighting is iCUE only". "Use iCUE profile" and the toggle itself always work. The toggle cannot be changed over MQTT (the binary sensor is read-only): a controller must not be able to grant itself control.

## Clean hand-back and what "release" means

"Use iCUE profile", MQTT control off and shutdown all paint alpha 0 on every LED and then call `CorsairReleaseControl(NULL)`. The SDK session stays connected (except on shutdown) so the device list, the session state sensor and availability keep working. A killed process is also safe: iCUE drops a client's layer when its session ends.

## Session-state reporting is de-flapped

While iCUE is not reachable the SDK alternates between `connecting` and `timeout` every few seconds. The bridge keeps reporting the failure state until the session connects, so controllers do not record a state change per retry.

## Install location and data folder share a parent

The NSIS installer (per-user mode) installs to `%LOCALAPPDATA%\icue-mqtt-bridge\`, the folder that also holds the log. Logs live in `logs\`, the SDK DLL in `sdk\`. Uninstalling removes the exe and keeps both folders and the config in `%APPDATA%\icue-mqtt-bridge\`.

## Things only configurable in the config file

The window has the everyday settings. `fps`, `default_transition`, `sunrise_minutes`, `notify_flashes`, `layer_priority`, exclusion by device *type* and the birth topic are config-file settings; the window preserves them when saving.

## One light per fan or strip is opt-in and keeps the whole-device light

The SDK describes what hangs off a controller through the channel properties (`CDPI_ChannelDeviceLedCountArray`, `CDPI_ChannelDeviceTypeArray`); the LEDs of the parts follow each other in LED id order, channel after channel (checked against the LED positions of a Commander CORE XT, an ELITE LCD cooler and a DDR5 kit). Splitting is off by default so existing setups keep their entities, and is switched on per device. A split device keeps its whole-device light: it commands all parts and sums up their state the way the PC light does for devices. In Home Assistant every part is a device of its own, linked to its controller with `via_device`. A device whose part sizes do not add up to its LED count is not split.

## Names are a discovery detail

Names set on the Lights tab are stored in the config file by light key (SDK device id, plus `#<part>` for a part) and are sent as the Home Assistant device name only. Light ids, topics and unique ids are derived from the model and the SDK device id and never follow a name, so renaming cannot break automations or other MQTT clients.
