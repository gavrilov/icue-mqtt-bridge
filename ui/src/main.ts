// Window of icue-mqtt-bridge. Vanilla TypeScript: the bridge logic lives in
// Rust; this file only renders snapshots and forwards user actions through
// Tauri commands.

interface LightView {
  state: "on" | "off";
  source: "mqtt" | "icue";
  color: [number, number, number];
  brightness: number;
  effect: string;
}

interface PartView {
  key: string;
  light_id: string;
  name: string;
  default_name: string;
  kind: string;
  led_count: number;
  light: LightView;
}

interface DeviceView {
  id: string;
  light_id: string;
  model: string;
  name: string;
  default_name: string;
  device_type: string;
  led_count: number;
  included: boolean;
  present: boolean;
  light: LightView;
  /** Fans / strips the device reports; 0 = cannot be split. */
  part_count: number;
  split: boolean;
  parts: PartView[];
}

interface Snapshot {
  sdk_state: string;
  sdk_connected: boolean;
  mqtt_connected: boolean;
  mqtt_error: string | null;
  mqtt_control: boolean;
  source: "mqtt" | "icue";
  effect_speed: number;
  last_error: string | null;
  group: LightView;
  devices: DeviceView[];
  effects: string[];
}

interface Settings {
  host: string;
  port: number;
  username: string;
  tls: boolean;
  client_id: string;
  base_topic: string;
  discovery: boolean;
  discovery_prefix: string;
  device_name: string;
  restore_on_start: boolean;
  autostart: boolean;
  password_stored: boolean;
}

interface About {
  version: string;
  commit: string;
  commit_date: string;
  build_date: string;
  repository: string;
  log_dir: string;
  config_path: string;
}

interface LightCommand {
  state?: "ON" | "OFF";
  color?: { r: number; g: number; b: number };
  brightness?: number;
  effect?: string;
}

interface TauriGlobal {
  core: { invoke<T>(command: string, args?: Record<string, unknown>): Promise<T> };
  event: { listen<T>(event: string, handler: (event: { payload: T }) => void): Promise<() => void> };
}

declare global {
  interface Window {
    __TAURI__?: TauriGlobal;
  }
}

const GROUP_LIGHT = "pc";
// Indent for parts in the light picker. No-break spaces: ordinary leading
// spaces are dropped from option labels.
const INDENT = String.fromCharCode(160).repeat(3);

function el<T extends HTMLElement>(id: string): T {
  const node = document.getElementById(id);
  if (!node) throw new Error(`missing element #${id}`);
  return node as T;
}

async function invoke<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  const tauri = window.__TAURI__;
  if (!tauri) throw new Error("not running inside the app");
  return tauri.core.invoke<T>(command, args);
}

const toHex = ([r, g, b]: [number, number, number]): string =>
  "#" + [r, g, b].map((c) => c.toString(16).padStart(2, "0")).join("");

function fromHex(hex: string): { r: number; g: number; b: number } {
  const n = parseInt(hex.slice(1), 16);
  return { r: (n >> 16) & 255, g: (n >> 8) & 255, b: n & 255 };
}

const typeNames: Record<string, string> = {
  keyboard: "Keyboard",
  mouse: "Mouse",
  mousemat: "Mousemat",
  headset: "Headset",
  headset_stand: "Headset stand",
  fan_led_controller: "Fan / LED controller",
  led_controller: "LED controller",
  memory_module: "Memory",
  cooler: "Cooler",
  motherboard: "Motherboard",
  graphics_card: "Graphics card",
  touchbar: "Touchbar",
  game_controller: "Game controller",
  unknown: "Unknown",
};

let snapshot: Snapshot | null = null;
let selectedLight = GROUP_LIGHT;
// While the user drags a slider or the colour picker, incoming snapshots
// must not move the control under the pointer.
const busyUntil = new Map<string, number>();

function markBusy(id: string): void {
  busyUntil.set(id, Date.now() + 1200);
}

function isBusy(id: string): boolean {
  return (busyUntil.get(id) ?? 0) > Date.now();
}

function setPill(id: string, text: string, level: "ok" | "warn" | "bad"): void {
  const pill = el<HTMLSpanElement>(id);
  pill.textContent = text;
  pill.className = `pill ${level}`;
}

function describeLight(light: LightView): string {
  if (light.source === "icue") return "On - iCUE profile";
  if (light.state === "off") return "Off (dark)";
  return `On - ${light.effect}`;
}

function currentLight(s: Snapshot): LightView {
  if (selectedLight !== GROUP_LIGHT) {
    for (const device of s.devices) {
      if (device.light_id === selectedLight) return device.light;
      const part = device.parts.find((p) => p.light_id === selectedLight);
      if (part) return part.light;
    }
    selectedLight = GROUP_LIGHT;
  }
  return s.group;
}

function renderLightOptions(s: Snapshot): void {
  const select = el<HTMLSelectElement>("light-select");
  const wanted = [
    { value: GROUP_LIGHT, label: "PC (all included devices)" },
    ...s.devices
      .filter((d) => d.included && d.present && d.led_count > 0)
      .flatMap((d) => [
        { value: d.light_id, label: d.split ? `${d.name} (all parts)` : d.name },
        ...d.parts.map((p) => ({ value: p.light_id, label: `${INDENT}${p.name}` })),
      ]),
  ];
  const current = Array.from(select.options).map((o) => `${o.value}|${o.text}`).join("\n");
  const next = wanted.map((o) => `${o.value}|${o.label}`).join("\n");
  if (current !== next) {
    select.replaceChildren(...wanted.map((o) => new Option(o.label, o.value)));
  }
  if (!wanted.some((o) => o.value === selectedLight)) selectedLight = GROUP_LIGHT;
  select.value = selectedLight;
}

function renderEffects(s: Snapshot): void {
  const select = el<HTMLSelectElement>("light-effect");
  if (select.options.length !== s.effects.length) {
    select.replaceChildren(...s.effects.map((name) => new Option(name, name)));
  }
}

function renderDevices(s: Snapshot): void {
  const body = el<HTMLTableSectionElement>("device-rows");
  const rows = s.devices.map((d) => {
    const tr = document.createElement("tr");
    if (!d.present) tr.className = "absent";
    const box = document.createElement("input");
    box.type = "checkbox";
    box.checked = d.included;
    box.title = d.included ? "Included: controllable over MQTT" : "Excluded: stays under iCUE";
    box.addEventListener("change", () => {
      void invoke("set_device_included", { deviceId: d.id, included: box.checked });
    });
    const cells: (string | HTMLElement)[] = [
      box,
      d.model,
      typeNames[d.device_type] ?? d.device_type,
      String(d.led_count),
      !d.present
        ? "Disconnected"
        : !d.included
          ? "Excluded (iCUE)"
          : d.led_count === 0
            ? "No controllable LEDs"
            : describeLight(d.light),
    ];
    cells.forEach((cell, index) => {
      const td = document.createElement("td");
      if (index === 3) td.className = "num";
      td.append(cell);
      tr.append(td);
    });
    tr.title = `SDK device id ${d.id}\nlight id ${d.light_id}`;
    return tr;
  });
  body.replaceChildren(...rows);
  el<HTMLParagraphElement>("devices-empty").hidden = s.devices.length > 0;
}

/** A name field that saves on Enter or when it loses the focus. */
function nameInput(key: string, name: string, defaultName: string): HTMLInputElement {
  const input = document.createElement("input");
  input.type = "text";
  input.maxLength = 80;
  input.placeholder = defaultName;
  input.title = `Default: ${defaultName}`;
  const custom = name === defaultName ? "" : name;
  input.value = custom;
  input.addEventListener("keydown", (event) => {
    if (event.key === "Enter") input.blur();
    if (event.key === "Escape") {
      input.value = custom;
      input.blur();
    }
  });
  input.addEventListener("change", () => {
    void invoke("set_light_name", { key, name: input.value.trim() });
  });
  return input;
}

function lightRow(label: string, input: HTMLInputElement, meta: string, lightId: string): HTMLDivElement {
  const row = document.createElement("div");
  row.className = "row";
  const caption = document.createElement("span");
  caption.className = "label";
  caption.textContent = label;
  const info = document.createElement("span");
  info.className = "meta";
  info.textContent = meta;
  row.title = `light id ${lightId}`;
  row.append(caption, input, info);
  return row;
}

// The Lights tab is rebuilt only when what it shows changed, and never while
// the user is typing a name.
let lightsShown = "";

function renderLights(s: Snapshot): void {
  const list = el<HTMLDivElement>("light-list");
  const devices = s.devices.filter((d) => d.included && d.led_count > 0);
  const wanted = JSON.stringify(
    devices.map((d) => [
      d.id,
      d.name,
      d.default_name,
      d.present,
      d.part_count,
      d.split,
      d.led_count,
      d.parts.map((p) => [p.key, p.name, p.default_name, p.led_count]),
    ]),
  );
  if (wanted === lightsShown || list.contains(document.activeElement)) return;
  lightsShown = wanted;
  const cards = devices.map((d) => {
    const card = document.createElement("div");
    card.className = d.present ? "light-card" : "light-card absent";
    card.append(
      lightRow(
        typeNames[d.device_type] ?? d.device_type,
        nameInput(d.id, d.name, d.default_name),
        `${d.led_count} LEDs${d.present ? "" : ", disconnected"}`,
        d.light_id,
      ),
    );
    if (d.part_count > 0) {
      const label = document.createElement("label");
      label.className = "row check";
      const box = document.createElement("input");
      box.type = "checkbox";
      box.checked = d.split;
      box.addEventListener("change", () => {
        void invoke("set_device_split", { deviceId: d.id, split: box.checked });
      });
      const text = document.createElement("span");
      text.textContent = `One light per part (${d.part_count} fans, strips or modules), as iCUE shows them`;
      label.append(box, text);
      card.append(label);
    }
    if (d.parts.length > 0) {
      const parts = document.createElement("div");
      parts.className = "parts";
      parts.append(
        ...d.parts.map((p) =>
          lightRow(p.kind, nameInput(p.key, p.name, p.default_name), `${p.led_count} LEDs`, p.light_id),
        ),
      );
      card.append(parts);
    }
    return card;
  });
  list.replaceChildren(...cards);
  el<HTMLParagraphElement>("lights-empty").hidden = devices.length > 0;
}

/** Colours the part of each slider track left of the thumb (see styles.css). */
function paintSliders(): void {
  for (const slider of Array.from(document.querySelectorAll<HTMLInputElement>('input[type="range"]'))) {
    const min = Number(slider.min || 0);
    const max = Number(slider.max || 100);
    const fill = max > min ? ((Number(slider.value) - min) / (max - min)) * 100 : 0;
    slider.style.setProperty("--fill", `${fill}%`);
  }
}

function render(s: Snapshot): void {
  snapshot = s;
  setPill(
    "pill-sdk",
    s.sdk_connected ? "iCUE SDK connected" : `iCUE SDK ${s.sdk_state.replace(/_/g, " ")}`,
    s.sdk_connected ? "ok" : "bad",
  );
  setPill(
    "pill-mqtt",
    s.mqtt_connected ? "MQTT connected" : "MQTT not connected",
    s.mqtt_connected ? "ok" : "bad",
  );
  setPill(
    "pill-source",
    s.source === "mqtt" ? "Source: MQTT" : "Source: iCUE",
    s.source === "mqtt" ? "ok" : "warn",
  );

  const errors = [s.last_error, s.mqtt_connected ? null : s.mqtt_error].filter(
    (text): text is string => !!text,
  );
  const errorLine = el<HTMLParagraphElement>("last-error");
  errorLine.hidden = errors.length === 0;
  errorLine.textContent = errors.join(" - ");

  el<HTMLInputElement>("allow-mqtt").checked = s.mqtt_control;
  el<HTMLElement>("source-text").textContent =
    s.source === "icue"
      ? "The iCUE profile is visible."
      : "An MQTT controller is painting on a layer above iCUE.";

  renderLightOptions(s);
  renderEffects(s);
  const light = currentLight(s);
  el<HTMLSpanElement>("light-state").textContent = describeLight(light);
  if (!isBusy("light-color")) el<HTMLInputElement>("light-color").value = toHex(light.color);
  if (!isBusy("light-brightness")) {
    el<HTMLInputElement>("light-brightness").value = String(Math.max(1, light.brightness));
  }
  showBrightness();
  if (!isBusy("light-effect")) el<HTMLSelectElement>("light-effect").value = light.effect;
  if (!isBusy("effect-speed")) el<HTMLInputElement>("effect-speed").value = String(s.effect_speed);
  el<HTMLOutputElement>("effect-speed-value").value = el<HTMLInputElement>("effect-speed").value;

  const usable = s.mqtt_control && s.sdk_connected;
  for (const id of [
    "light-select",
    "light-on",
    "light-off",
    "light-color",
    "light-brightness",
    "light-effect",
    "effect-speed",
  ]) {
    (el<HTMLInputElement>(id) as HTMLInputElement | HTMLSelectElement | HTMLButtonElement).disabled =
      !usable;
  }
  el<HTMLButtonElement>("use-icue").disabled = !s.sdk_connected || s.source === "icue";
  el<HTMLParagraphElement>("control-hint").textContent = !s.sdk_connected
    ? "iCUE is not connected. Start iCUE and enable the SDK in its settings."
    : !s.mqtt_control
      ? "MQTT control is off: lighting is iCUE only. These controls act like an MQTT command, so they are disabled too."
      : "These controls act exactly like an MQTT command and are published back to MQTT controllers.";

  renderDevices(s);
  renderLights(s);
  paintSliders();
}

function showBrightness(): void {
  const value = Number(el<HTMLInputElement>("light-brightness").value);
  el<HTMLOutputElement>("light-brightness-value").value = `${Math.round((value / 255) * 100)}%`;
}

// Coalesce rapid slider / colour picker events into one command per 60 ms.
let pending: LightCommand | null = null;
let timer: number | undefined;

function sendLight(command: LightCommand, immediate = false): void {
  pending = { ...(pending ?? {}), ...command };
  const flush = (): void => {
    timer = undefined;
    const next = pending;
    pending = null;
    if (next) void invoke("light_command", { lightId: selectedLight, command: next });
  };
  if (immediate) {
    window.clearTimeout(timer);
    flush();
  } else if (timer === undefined) {
    timer = window.setTimeout(flush, 60);
  }
}

function bindControls(): void {
  document.addEventListener("input", (event) => {
    if ((event.target as HTMLInputElement).type === "range") paintSliders();
  });
  el<HTMLInputElement>("allow-mqtt").addEventListener("change", (event) => {
    void invoke("set_mqtt_control", { allowed: (event.target as HTMLInputElement).checked });
  });
  el<HTMLButtonElement>("use-icue").addEventListener("click", () => {
    void invoke("use_icue_profile");
  });
  el<HTMLSelectElement>("light-select").addEventListener("change", (event) => {
    selectedLight = (event.target as HTMLSelectElement).value;
    busyUntil.clear();
    if (snapshot) render(snapshot);
  });
  el<HTMLButtonElement>("light-on").addEventListener("click", () => sendLight({ state: "ON" }, true));
  el<HTMLButtonElement>("light-off").addEventListener("click", () => sendLight({ state: "OFF" }, true));
  el<HTMLInputElement>("light-color").addEventListener("input", (event) => {
    markBusy("light-color");
    sendLight({ state: "ON", color: fromHex((event.target as HTMLInputElement).value) });
  });
  el<HTMLInputElement>("light-brightness").addEventListener("input", (event) => {
    markBusy("light-brightness");
    showBrightness();
    sendLight({ state: "ON", brightness: Number((event.target as HTMLInputElement).value) });
  });
  el<HTMLSelectElement>("light-effect").addEventListener("change", (event) => {
    markBusy("light-effect");
    sendLight({ state: "ON", effect: (event.target as HTMLSelectElement).value }, true);
  });
  el<HTMLInputElement>("effect-speed").addEventListener("input", (event) => {
    markBusy("effect-speed");
    const value = Number((event.target as HTMLInputElement).value);
    el<HTMLOutputElement>("effect-speed-value").value = String(value);
    void invoke("set_effect_speed", { speed: value });
  });
}

function bindTabs(): void {
  const tabs = Array.from(document.querySelectorAll<HTMLButtonElement>("nav button[data-tab]"));
  for (const tab of tabs) {
    tab.addEventListener("click", () => {
      for (const other of tabs) {
        const selected = other === tab;
        other.setAttribute("aria-selected", String(selected));
        el<HTMLElement>(`tab-${other.dataset.tab}`).hidden = !selected;
      }
      if (tab.dataset.tab === "mqtt") void loadSettings();
    });
  }
}

function readSettings(): Settings {
  return {
    host: el<HTMLInputElement>("s-host").value.trim(),
    port: Number(el<HTMLInputElement>("s-port").value) || 1883,
    username: el<HTMLInputElement>("s-username").value.trim(),
    tls: el<HTMLInputElement>("s-tls").checked,
    client_id: el<HTMLInputElement>("s-client-id").value.trim(),
    base_topic: el<HTMLInputElement>("s-base-topic").value.trim(),
    discovery: el<HTMLInputElement>("s-discovery").checked,
    discovery_prefix: el<HTMLInputElement>("s-prefix").value.trim(),
    device_name: el<HTMLInputElement>("s-device-name").value.trim(),
    restore_on_start: el<HTMLInputElement>("s-restore").checked,
    autostart: el<HTMLInputElement>("s-autostart").checked,
    password_stored: false,
  };
}

/** Shown in the password field while a stored password is kept. The window
 * never receives the real password, so the length says nothing about it. */
const PASSWORD_MASK = "*".repeat(10);
/** True while the field shows the mask instead of something the user typed. */
let passwordMasked = false;
/** Whether Credential Manager has a password for the loaded settings. */
let passwordStored = false;

function showPasswordMask(show: boolean): void {
  passwordMasked = show;
  el<HTMLInputElement>("s-password").value = show ? PASSWORD_MASK : "";
}

/** The password to store, or null to keep the stored one. */
function passwordField(): string | null {
  if (passwordMasked) return null;
  const value = el<HTMLInputElement>("s-password").value;
  return value === "" ? null : value;
}

function showResult(text: string, level: "ok" | "bad" | ""): void {
  const line = el<HTMLParagraphElement>("settings-result");
  line.textContent = text;
  line.className = `hint ${level}`;
}

async function loadSettings(): Promise<void> {
  const s = await invoke<Settings>("get_settings");
  el<HTMLInputElement>("s-host").value = s.host;
  el<HTMLInputElement>("s-port").value = String(s.port);
  el<HTMLInputElement>("s-username").value = s.username;
  passwordStored = s.password_stored;
  showPasswordMask(passwordStored);
  el<HTMLInputElement>("s-tls").checked = s.tls;
  el<HTMLInputElement>("s-client-id").value = s.client_id;
  el<HTMLInputElement>("s-base-topic").value = s.base_topic;
  el<HTMLInputElement>("s-discovery").checked = s.discovery;
  el<HTMLInputElement>("s-prefix").value = s.discovery_prefix;
  el<HTMLInputElement>("s-device-name").value = s.device_name;
  el<HTMLInputElement>("s-restore").checked = s.restore_on_start;
  el<HTMLInputElement>("s-autostart").checked = s.autostart;
  el<HTMLParagraphElement>("password-hint").textContent = s.password_stored
    ? "A password is stored in Windows Credential Manager. Type a new one to replace it."
    : "No password stored yet. It is saved to Windows Credential Manager, never to the config file.";
}

function bindLights(): void {
  // A rebuild that was held back while a name was being typed.
  el<HTMLDivElement>("light-list").addEventListener("focusout", () => {
    window.setTimeout(() => {
      if (snapshot) renderLights(snapshot);
    }, 0);
  });
}

function bindSettings(): void {
  // The mask is a placeholder, not text to edit: it goes away when the field
  // gets the focus and comes back when the field is left empty.
  const password = el<HTMLInputElement>("s-password");
  password.addEventListener("focus", () => {
    if (passwordMasked) showPasswordMask(false);
  });
  password.addEventListener("input", () => {
    // Typed or pasted without the focus event having cleared the mask.
    passwordMasked = false;
  });
  password.addEventListener("blur", () => {
    if (password.value === "" && passwordStored) showPasswordMask(true);
  });
  el<HTMLFormElement>("settings-form").addEventListener("submit", (event) => {
    event.preventDefault();
    showResult("Saving...", "");
    invoke<string>("save_settings", { settings: readSettings(), password: passwordField() })
      .then((message) => {
        showResult(message, "ok");
        return loadSettings();
      })
      .catch((error: unknown) => showResult(String(error), "bad"));
  });
  el<HTMLButtonElement>("test-connection").addEventListener("click", () => {
    showResult("Testing...", "");
    invoke<string>("test_connection", { settings: readSettings(), password: passwordField() })
      .then((message) => showResult(message, "ok"))
      .catch((error: unknown) => showResult(String(error), "bad"));
  });
}

async function loadAbout(): Promise<void> {
  const about = await invoke<About>("get_about");
  const rows: [string, string][] = [
    ["Version", about.version],
    ["Commit", `${about.commit} (${about.commit_date})`],
    ["Built", about.build_date],
    ["Repository", about.repository],
    ["Config", about.config_path],
    ["Logs", about.log_dir],
  ];
  el<HTMLElement>("about-list").replaceChildren(
    ...rows.flatMap(([name, value]) => {
      const dt = document.createElement("dt");
      dt.textContent = name;
      const dd = document.createElement("dd");
      dd.textContent = value;
      return [dt, dd];
    }),
  );
  el<HTMLButtonElement>("open-repo").addEventListener("click", () => void invoke("open_repository"));
  el<HTMLButtonElement>("open-logs").addEventListener("click", () => void invoke("open_log_folder"));
}

async function start(): Promise<void> {
  bindTabs();
  bindControls();
  bindLights();
  bindSettings();
  const tauri = window.__TAURI__;
  if (!tauri) {
    el<HTMLParagraphElement>("last-error").hidden = false;
    el<HTMLParagraphElement>("last-error").textContent =
      "This page is the window of icue-mqtt-bridge and only works inside the app.";
    return;
  }
  await tauri.event.listen<Snapshot>("snapshot", (event) => render(event.payload));
  render(await invoke<Snapshot>("get_snapshot"));
  await loadAbout();
  await loadSettings();
}

void start();

export {};
