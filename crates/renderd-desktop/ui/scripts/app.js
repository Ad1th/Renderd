// Wires the page to the backend: keeps the latest state and redraws from it.

import * as api from "./api.js";
import * as spark from "./spark.js";
import { parsePin, pinFresh, pinPlaceholder, secondsLeft, spaced } from "./pin.js";
import { size } from "./format.js";
import { availableOn, connectsOnEnter, describe, labels, stageLabels } from "./view.js";

/** Where the free Virtual Display Driver that extend mode needs on Windows is published. */
const DRIVER_PAGE = "https://github.com/VirtualDrivers/Virtual-Display-Driver/releases";

const $ = (id) => document.getElementById(id);

const state = {
  info: { version: "", platform: "macos", roles: ["host"] },
  settings: null,
  status: null,
  access: "unneeded",
  accessibility: "unneeded",
  // Computers sharing their screen on this network, newest list.
  found: [],
  bitrates: [],
  typedHostError: "",
  typedPinError: "",
  // Whether the PIN step shows, and the `{ host, pin }` to start again with
  // once the session that asked for the PIN has ended.
  asksPin: false,
  again: null,
  // When the host's current PIN first arrived, to stop showing it once the
  // host has moved on to a new one.
  pinSeen: { pin: null, at: null },
  // What GitHub said about new releases, and whether one is installing.
  update: { state: "current" },
  installing: false,
  updateError: "",
};

/** Ticks once a second while a PIN shows, for its countdown. */
let pinTimer = null;

/** Whether a session is in progress, so options are locked. */
const running = () => !["stopped", "failed"].includes(state.status.phase);

function renderStage() {
  const { status, info } = state;
  const stage = $("stage");
  stage.dataset.phase = status.phase;
  stage.dataset.role = status.role;

  const labels = stageLabels(status.role, info.platform);
  $("near-label").textContent = labels.near;
  $("far-label").textContent = labels.far;

  // The picture lands on the other computer when sharing, on this one when viewing.
  const text = status.phase === "streaming" ? size(status.stream) : "";
  $("near-size").textContent = status.role === "viewer" ? text : "";
  $("far-size").textContent = status.role === "host" ? text : "";
}

function renderStats(stats) {
  $("stats").hidden = !stats;
  // An SVG element has no `hidden` property, only the attribute.
  $("spark").toggleAttribute("hidden", !stats);
  if (!stats) return;
  ["a", "b", "c"].forEach((slot, index) => {
    const stat = stats[index];
    $(`stat-${slot}-label`).textContent = stat.label;
    const value = $(`stat-${slot}`);
    value.textContent = stat.value;
    if (stat.unit) {
      const unit = document.createElement("small");
      unit.textContent = stat.unit;
      value.append(unit);
    }
  });
  $("spark").querySelector("polyline").setAttribute("points", spark.points(state.bitrates));
}

function renderPanel() {
  // Starting again with a PIN passes through "stopped". Show one steady step.
  const status = state.again ? { ...state.status, phase: "starting", problem: null } : state.status;
  const view = describe(status, state.access, state.info.platform, {
    control: state.settings.host.allow_control,
    accessibility: state.accessibility,
  });
  document.body.dataset.phase = status.phase;

  $("eyebrow").textContent = view.eyebrow;
  $("title").textContent = view.title;
  $("lede").textContent = view.lede;
  $("lede").hidden = !view.lede;

  $("address-row").hidden = !view.address;
  $("address").textContent = view.address ?? "";

  renderStats(view.stats);
  renderPin(view.pin);
  renderCode(view.code);

  $("notice").hidden = !view.notice;
  if (view.notice) {
    $("notice-text").textContent = view.notice.text;
    $("notice-action").textContent = view.notice.action ?? "";
    $("notice-action").hidden = !view.notice.action;
    $("notice-action").dataset.run = view.notice.run ?? "";
  }

  const primary = $("primary");
  const typed = view.connectForm && $("host-input").value.trim() !== "";
  primary.textContent = typed ? "Connect" : view.primary.label;
  primary.dataset.action = view.primary.action ?? "";
  primary.disabled = !view.primary.action;
  primary.classList.toggle("quiet", view.primary.quiet);
  $("secondary").hidden = !view.secondary;
  $("secondary").textContent = view.secondary?.label ?? "";

  $("connect-form").hidden = !view.connectForm && !view.pinForm;
  $("host-part").hidden = Boolean(view.pinForm);
  askPin(Boolean(view.pinForm));
  $("host-error").textContent = state.typedHostError;
  $("host-error").hidden = !state.typedHostError;
  $("pin-error").textContent = state.typedPinError;
  $("pin-error").hidden = !state.typedPinError;
  if (view.connectForm) renderRecent();
}

/** Readies the PIN field when the other computer starts asking for a PIN. */
function askPin(asked) {
  if (asked === state.asksPin) return;
  state.asksPin = asked;
  $("pin-input").placeholder = pinPlaceholder(asked);
  if (!asked) return;
  // Whatever is in there was refused, or belonged to another computer.
  $("pin-input").value = "";
  $("pin-input").focus();
}

function renderPin(pin) {
  if (pin !== state.pinSeen.pin) state.pinSeen = { pin, at: pin ? Date.now() : null };
  const now = Date.now();
  const show = Boolean(pin) && pinFresh(state.pinSeen.at, now);
  $("pin-row").hidden = !show;
  $("pin").textContent = show ? spaced(pin) : "";
  $("pin-left").textContent = show ? `${secondsLeft(state.pinSeen.at, now)} s left` : "";

  if (show && !pinTimer) {
    pinTimer = setInterval(render, 1000);
  } else if (!show && pinTimer) {
    clearInterval(pinTimer);
    pinTimer = null;
  }
}

/** The connection or reply code, with the field for a reply on the host. */
function renderCode(code) {
  $("code-row").hidden = !code;
  if (!code) {
    state.replyError = "";
    return;
  }
  $("code-label").textContent = code.label;
  $("code").textContent = code.text;
  $("code-hint").textContent = code.hint;
  $("reply-row").hidden = !code.reply;
  $("reply-error").hidden = !state.replyError;
  $("reply-error").textContent = state.replyError ?? "";
}

/** Hands the pasted reply code to the host. */
async function sendReply() {
  const code = $("reply-input").value.trim();
  if (!code) return;
  try {
    await api.sendReply(code);
    state.replyError = "";
    $("reply-input").value = "";
    $("send-reply").textContent = "Sent";
    setTimeout(() => ($("send-reply").textContent = "Use"), 1500);
  } catch (error) {
    state.replyError = String(error);
  }
  render();
}

/** A chip that fills in `address` and connects to it. */
function hostChip(label, address, found) {
  const chip = document.createElement("button");
  chip.type = "button";
  chip.className = found ? "chip found" : "chip";
  chip.textContent = label;
  chip.title = found ? `On this network at ${address}` : address;
  chip.addEventListener("click", () => {
    $("host-input").value = address;
    connect(address);
  });
  return chip;
}

function renderRecent() {
  // Computers found on the network first, then addresses typed before.
  const found = state.found.slice(0, 3);
  const seen = new Set(found.map((host) => host.address));
  const recent = state.settings.viewer.recent_hosts.filter((address) => !seen.has(address));
  const chips = [
    ...found.map((host) => hostChip(host.name, host.address, true)),
    ...recent.slice(0, Math.max(0, 3 - found.length)).map((address) => hostChip(address, address, false)),
  ];
  $("recent").replaceChildren(...chips);
}

/** Looks for hosts again while this computer waits to view. */
async function refreshFound() {
  const waiting = state.settings?.role === "viewer" && state.status && !running();
  if (waiting && document.visibilityState === "visible") {
    try {
      state.found = await api.findHosts();
    } catch (error) {
      console.warn(error);
    }
    render();
  }
  setTimeout(refreshFound, 6000);
}

function readSetting(path) {
  return path.split(".").reduce((value, key) => value?.[key], state.settings);
}

function renderOptions() {
  const role = state.settings.role;
  $("options").dataset.locked = String(running());

  const { platform } = state.info;
  document.querySelectorAll(".segmented[data-setting]").forEach((group) => {
    if (group.dataset.role) group.hidden = group.dataset.role !== role;
    if (!availableOn(group.dataset.only, platform)) group.hidden = true;
    const current = String(readSetting(group.dataset.setting));
    group.querySelectorAll("button").forEach((button) => {
      button.setAttribute("aria-checked", String(button.dataset.value === current));
    });
  });

  document.querySelectorAll(".setting[data-role]").forEach((section) => {
    section.hidden = section.dataset.role !== role || !availableOn(section.dataset.only, platform);
  });
  $("role-setting").hidden = state.info.roles.length < 2;
  $("port-input").value = state.settings.host.port;
  $("display-input").value = state.settings.host.display_id;
  // macOS needs Accessibility; Linux asks through the desktop's own dialog.
  $("accessibility-row").hidden = !state.settings.host.allow_control || platform !== "macos";
  $("portal-row").hidden = !state.settings.host.allow_control || platform !== "linux";
  $("port-input").disabled = running();
  $("display-input").disabled = running();
}

/** Label, hover text and action of the update button, or null to hide it. */
function updateView() {
  const { update } = state;
  if (state.updateError) return { label: "Retry update", title: state.updateError, run: "install" };
  if (state.installing) return { label: "Updating...", title: "", run: null };
  if (update.state === "ready") {
    return { label: "Update", title: `Renderd ${update.version} is ready. The app restarts to finish.`, run: "install" };
  }
  if (update.state === "manual") {
    return { label: "Update", title: `Renderd ${update.version} is out. Opens its download page.`, run: "open" };
  }
  return null;
}

function renderUpdate() {
  // Not while sharing or viewing: an update restarts the app.
  const view = running() ? null : updateView();
  const button = $("update-action");
  button.hidden = !view;
  if (!view) return;
  button.textContent = view.label;
  button.title = view.title;
  button.disabled = !view.run;
  button.dataset.run = view.run ?? "";
}

function render() {
  if (!state.status || !state.settings) return;
  renderStage();
  renderPanel();
  renderUpdate();
  renderOptions();
}

async function checkUpdate() {
  if (!state.settings?.updates?.check) return;
  try {
    state.update = await api.checkUpdate();
  } catch (error) {
    console.warn(error);
  }
  render();
}

async function runUpdate(run) {
  if (run === "open") {
    api.openRelease(state.update.url).catch(console.warn);
    return;
  }
  state.updateError = "";
  state.installing = true;
  render();
  try {
    // On success the app quits and the new version opens.
    await api.installUpdate();
  } catch (error) {
    state.updateError = String(error);
  }
  state.installing = false;
  render();
}

/** Takes a new status from the backend. */
function onStatus(status) {
  const wasStreaming = state.status?.phase === "streaming";
  state.status = status;
  if (state.again && !running()) {
    const { host, pin } = state.again;
    state.again = null;
    start(host, pin);
    return;
  }
  // A PIN is used once. After the host lets this computer in, the next connect
  // needs none, so the field is emptied rather than kept around.
  if (status.role === "viewer" && status.phase === "streaming") {
    $("pin-input").value = "";
    state.typedPinError = "";
  }
  if (status.phase === "streaming") {
    state.bitrates = spark.push(state.bitrates, status.metrics.bitrate_kbps);
  } else if (wasStreaming) {
    state.bitrates = [];
  }
  render();
}

function appendLog(line) {
  const logs = $("logs");
  const pinned = logs.scrollTop + logs.clientHeight >= logs.scrollHeight - 4;
  const row = document.createElement("span");
  row.className = line.level;
  row.textContent = `${line.message}\n`;
  logs.append(row);
  while (logs.childElementCount > 400) logs.firstElementChild.remove();
  if (pinned) logs.scrollTop = logs.scrollHeight;
}

/** Writes a changed copy of the settings and redraws with what was saved. */
async function updateSettings(change) {
  const next = structuredClone(state.settings);
  change(next);
  try {
    state.settings = await api.saveSettings(next);
    state.status = await api.getStatus();
  } catch (error) {
    console.warn(error);
  }
  render();
}

function writeSetting(path, raw) {
  const keys = path.split(".");
  const value = raw === "true" ? true : raw === "false" ? false : raw;
  return updateSettings((settings) => {
    const last = keys.pop();
    const target = keys.reduce((object, key) => object[key], settings);
    target[last] = value;
  });
}

/** Connects to `host`, or to whatever is found if there is none. */
function connect(host) {
  // The PIN only matters when viewing; the field is hidden otherwise.
  const { pin, error } = $("connect-form").hidden ? { pin: null } : parsePin($("pin-input").value);
  if (error) {
    state.typedHostError = "";
    state.typedPinError = error;
    render();
    return;
  }
  start(host, pin);
}

async function start(host, pin) {
  state.typedHostError = "";
  state.typedPinError = "";
  try {
    onStatus(await api.start(host, pin));
    state.settings = await api.getSettings();
  } catch (error) {
    // The backend checks the PIN too; its complaint belongs under that field.
    const message = String(error);
    if (message.includes("PIN")) state.typedPinError = message;
    else state.typedHostError = message;
  }
  render();
}

/** The address typed in, or null to look for a computer. */
const typedHost = () => $("host-input").value.trim() || null;

/** Starts again with the PIN that the other computer asked for. */
function connectWithPin() {
  const { pin, error } = parsePin($("pin-input").value);
  if (!pin) {
    state.typedPinError = error ?? "Type the 6 digits shown on the other computer.";
    render();
    return;
  }
  if (!running()) {
    start(typedHost(), pin);
    return;
  }
  state.typedPinError = "";
  state.again = { host: typedHost(), pin };
  render();
  api.stop();
}

function stop() {
  state.again = null;
  api.stop();
}

async function refreshAccess() {
  [state.access, state.accessibility] = await Promise.all([api.screenAccess(), api.accessibilityAccess()]);
  render();
}

async function grantAccess() {
  state.access = await api.requestScreenAccess();
  if (state.access === "denied") await api.openScreenSettings();
  render();
}

function bind() {
  // One button does it all: an empty field means "find it", a filled one "dial it".
  const go = () => {
    const { action } = $("primary").dataset;
    if (action === "start") connect($("connect-form").hidden ? null : typedHost());
    if (action === "pin") connectWithPin();
    if (action === "stop") stop();
  };
  $("primary").addEventListener("click", go);
  $("secondary").addEventListener("click", stop);
  $("connect-form").addEventListener("submit", (event) => {
    event.preventDefault();
    go();
  });
  // With two fields the form no longer submits on Enter by itself.
  // Only the two fields: Enter on a recent-host chip clicks that chip instead.
  $("connect-form").addEventListener("keydown", (event) => {
    if (!connectsOnEnter(event)) return;
    event.preventDefault();
    go();
  });
  $("host-input").addEventListener("input", () => {
    state.typedHostError = "";
    render();
  });
  $("pin-input").addEventListener("input", () => {
    state.typedPinError = "";
    render();
  });

  $("copy-address").addEventListener("click", (event) => copy($("address").textContent, event.currentTarget));
  $("copy-code").addEventListener("click", (event) => copy($("code").textContent, event.currentTarget));
  $("send-reply").addEventListener("click", sendReply);
  $("reply-input").addEventListener("keydown", (event) => {
    if (event.key === "Enter" && !event.isComposing) sendReply();
  });
  $("copy-logs").addEventListener("click", (event) => copy($("logs").textContent, event.currentTarget));
  $("update-action").addEventListener("click", (event) => runUpdate(event.currentTarget.dataset.run));
  $("notice-action").addEventListener("click", (event) => {
    if (event.currentTarget.dataset.run === "grant") grantAccess();
    if (event.currentTarget.dataset.run === "accessibility") api.openAccessibilitySettings();
    if (event.currentTarget.dataset.run === "driver") api.openRelease(DRIVER_PAGE);
  });

  document.querySelectorAll(".segmented[data-setting]").forEach((group) => {
    group.addEventListener("click", (event) => {
      const button = event.target.closest("button");
      if (!button || running()) return;
      writeSetting(group.dataset.setting, button.dataset.value);
    });
  });

  $("port-input").addEventListener("change", (event) => {
    const port = Number.parseInt(event.target.value, 10);
    updateSettings((settings) => {
      settings.host.port = port >= 1 && port <= 65535 ? port : 4433;
    });
  });
  $("display-input").addEventListener("change", (event) => {
    const display = Number.parseInt(event.target.value, 10);
    updateSettings((settings) => {
      settings.host.display_id = display >= 0 ? display : 0;
    });
  });

  $("open-accessibility").addEventListener("click", () => api.openAccessibilitySettings());

  $("open-settings").addEventListener("click", () => toggleSheet(true));
  $("close-settings").addEventListener("click", () => toggleSheet(false));
  document.addEventListener("keydown", (event) => {
    if (event.key === "Escape") toggleSheet(false);
  });

  // On macOS the permission can be granted in System Settings while the app is open.
  window.addEventListener("focus", refreshAccess);
}

function toggleSheet(open) {
  $("sheet").hidden = !open;
  if (open) {
    const logs = $("logs");
    logs.scrollTop = logs.scrollHeight;
    $("close-settings").focus();
  } else {
    $("open-settings").focus();
  }
}

/** Copies `text` and says so on the button for a moment. */
async function copy(text, button) {
  const label = button.textContent;
  try {
    await navigator.clipboard.writeText(text);
    button.textContent = "Copied";
  } catch {
    button.textContent = "Select it";
  }
  setTimeout(() => {
    button.textContent = label;
  }, 1200);
}

/** Words in the page that depend on the platform. */
function applyLabels(platform) {
  const text = labels(platform);
  $("host-label").textContent = text.hostAddress;
  $("pin-label").textContent = text.pinFrom;
  $("pin-for").textContent = text.pinFor;
  $("extend-option").title = text.extendHint;
  $("mirror-option").title = text.mirrorHint;
  $("codec-auto").title = text.codecHint;
  $("control-title").textContent = text.controlTitle;
  $("control-hint").textContent = text.controlHint;
  $("control-choice").setAttribute("aria-label", text.controlTitle);
}

async function main() {
  bind();
  await api.onStatus(onStatus);
  await api.onLog(appendLog);

  const [info, settings, status, logs, access, accessibility] = await Promise.all([
    api.appInfo(),
    api.getSettings(),
    api.getStatus(),
    api.getLogs(),
    api.screenAccess(),
    api.accessibilityAccess(),
  ]);
  Object.assign(state, { info, settings, access, accessibility });
  document.documentElement.dataset.platform = info.platform;
  applyLabels(info.platform);
  $("version").textContent = `Renderd ${info.version}`;
  logs.forEach(appendLog);
  onStatus(status);
  checkUpdate();
  refreshFound();
}

main();
