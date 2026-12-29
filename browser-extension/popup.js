// The popup: choose the venue, seat, PA system and listening mode, switch the
// tab on and off, and read the delay and the limiter.
import { DEFAULTS, load, normalize } from "./settings.js";

const $ = (id) => document.getElementById(id);
const t = (key, ...args) => chrome.i18n.getMessage(key, args.map(String)) || key;
const key = (prefix, id) => `${prefix}_${id.replaceAll("-", "_")}`;

let catalog = null;
let settings = { ...DEFAULTS };
let tab = null;
let status = { running: false, tabId: null };
let busy = false;
let lastError = null;

function option(value, label, disabled = false) {
  const o = document.createElement("option");
  o.value = value;
  o.textContent = label;
  o.disabled = disabled;
  return o;
}

function named(prefix, id, fallback) {
  const k = key(prefix, id);
  const text = chrome.i18n.getMessage(k);
  return text || fallback || id;
}

function venueOf(id) {
  return catalog.venues.find((v) => v.id === id) || catalog.venues[0];
}

function fillSelects() {
  $("venue").replaceChildren(
    ...catalog.venues.map((v) => option(v.id, named("venue", v.id, v.title))),
  );
  $("seat").replaceChildren(...catalog.seats.map((s) => option(s, named("seat", s))));
  $("mode").replaceChildren(...catalog.modes.map((m) => option(m, named("mode", m))));
  $("quality").replaceChildren(...catalog.qualities.map((q) => option(q, named("quality", q))));
  fillRigs();
}

function fillRigs() {
  const venue = venueOf(settings.venue);
  $("rig").replaceChildren(
    option("", t("rig_own")),
    ...catalog.rigs.map((r) => option(r.id, named("rig", r.id, r.title), !venue.rigs[r.id]?.ok)),
  );
  if (settings.rig && !venue.rigs[settings.rig]?.ok) settings.rig = "";
}

function signed(x, digits = 0) {
  const v = x.toFixed(digits);
  return x > 0 ? `+${v}` : v.replace("-", "−");
}

function showSettings() {
  $("venue").value = settings.venue;
  $("seat").value = settings.seat;
  $("rig").value = settings.rig;
  $("mode").value = settings.mode;
  $("quality").value = settings.quality;
  $("occupancy").value = String(settings.occupancy);
  if ($("occupancy").value === "") $("occupancy").value = "1";
  $("sub").value = String(settings.subOffsetDb);
  $("trim").value = String(settings.trimDb);
  $("yaw").value = String(settings.yawDeg);
  $("match").checked = settings.matchLevel;
  const venue = venueOf(settings.venue);
  const fit = settings.rig ? venue.rigs[settings.rig] : null;
  const sub = fit?.sub_level_db ?? venue.sub_level_db;
  $("sub-value").textContent =
    `${signed(sub + settings.subOffsetDb)} ${t("unit_db")} (${signed(settings.subOffsetDb)})`;
  $("trim-value").textContent = `${signed(settings.trimDb)} ${t("unit_db")}`;
  $("yaw-value").textContent = `${signed(settings.yawDeg)}°`;
  $("venue-hint").textContent =
    `${venue.title} · ${t("reverb_time", venue.t_mid_s.toFixed(1))}`;
  $("rig-hint").textContent = fit
    ? [fit.summary, ...(fit.notes || [])].join(" · ")
    : venue.rig;
}

function db(x) {
  return 20 * Math.log10(Math.max(x, 1e-6));
}

function showStatus() {
  const here = status.running && tab && status.tabId === tab.id;
  const elsewhere = status.running && !here;
  const button = $("toggle");
  button.textContent = here ? t("turn_off") : elsewhere ? t("switch_here") : t("turn_on");
  button.classList.toggle("on", !!here);
  button.disabled = busy || !tab;
  $("bypass").disabled = !status.running;
  $("bypass").checked = !!status.bypass;

  let line;
  const error = status.error || lastError;
  if (busy) line = t("status_starting");
  else if (error) line = t("error_prefix", error);
  else if (!status.running) line = t("status_off");
  else if (status.state === "suspended") line = t("status_suspended");
  else if (status.bypass) line = t("status_bypass");
  else if (status.computing && status.venue) line = t("status_switching", status.venue.label);
  else if (status.computing || !status.venue) line = t("status_computing");
  else line = t("status_ready", ((status.computeMs || 0) / 1000).toFixed(1));
  if (elsewhere && !busy) line = `${t("status_other_tab")} · ${line}`;
  else if (here && !busy && !error) line = `${t("status_on")} · ${line}`;
  $("status").textContent = line;

  const dash = "–";
  if (status.running) {
    // The buffer of the audio context, the look-ahead of the limiter and,
    // with a venue, the stretch of its response before the direct sound.
    const lead = status.venue && !status.bypass
      ? Math.max(0, status.venue.directArrivalMs - status.venue.trimmedMs)
      : 0;
    const processing = status.baseLatencyMs + status.lookaheadMs + lead;
    const capture = status.captureLatencyMs ?? 0;
    const total = capture + processing + status.outputLatencyMs;
    $("delay-total").textContent = `${total.toFixed(1)} ${t("unit_ms")}`;
    $("delay-parts").textContent = [
      status.captureLatencyMs == null ? null : `${t("delay_capture")} ${capture.toFixed(1)}`,
      `${t("delay_processing")} ${processing.toFixed(1)}`,
      `${t("delay_output")} ${status.outputLatencyMs.toFixed(1)} ${t("unit_ms")}`,
    ]
      .filter(Boolean)
      .join(" + ");
    const reduction = db(status.meter?.minGain ?? 1);
    $("limiter").textContent = `${signed(Math.min(0, reduction), 1)} ${t("unit_db")}`;
    $("limiter-bar").style.width = `${Math.min(100, (-reduction / 12) * 100)}%`;
    const peak = status.meter?.peakOut ?? 0;
    $("peak").textContent = peak > 1e-5 ? `${signed(db(peak), 1)} dBFS` : dash;
  } else {
    for (const id of ["delay-total", "limiter", "peak"]) $(id).textContent = dash;
    $("delay-parts").textContent = "";
    $("limiter-bar").style.width = "0";
  }
  const v = status.running ? status.venue : null;
  $("level").textContent = v
    ? `${signed(v.levelDb + v.wetGainDb, 1)} ${t("unit_db")}`
    : dash;
  $("tail").textContent = v ? `${v.seconds.toFixed(1)} ${t("unit_s")}` : dash;
  $("arrival").textContent = v ? `${v.directArrivalMs.toFixed(0)} ${t("unit_ms")}` : dash;
}

async function ask(target, message) {
  try {
    return await chrome.runtime.sendMessage({ ...message, target });
  } catch {
    return null;
  }
}

async function refresh() {
  const answer = await ask("background", { type: "status" });
  if (answer) status = answer;
  showStatus();
}

function changed() {
  settings = normalize(settings);
  showSettings();
  lastError = null;
  // Hand off synchronously, before the popup can disappear. The background
  // owns persistence and the audio page coalesces expensive IR changes.
  ask("background", { type: "settings", settings }).then((answer) => {
    if (answer?.error) {
      lastError = answer.error;
      showStatus();
    }
  });
}

async function toggle() {
  if (busy || !tab) return;
  busy = true;
  lastError = null;
  showStatus();
  try {
    const here = status.running && status.tabId === tab.id;
    if (here) {
      status = (await ask("background", { type: "stop" })) || { running: false, tabId: null };
    } else {
      if (status.running) await ask("background", { type: "stop" });
      const streamId = await chrome.tabCapture.getMediaStreamId({ targetTabId: tab.id });
      const answer = await ask("background", {
        type: "start",
        tabId: tab.id,
        streamId,
      });
      status = answer || { running: false, tabId: null, error: "no answer" };
      if (status.error) lastError = status.error;
    }
  } catch (error) {
    lastError = String(error?.message || error);
    status = { running: false, tabId: null };
  } finally {
    busy = false;
    showStatus();
  }
}

function bind() {
  const select = (id, field, parse = (x) => x, after = null) => {
    $(id).addEventListener("change", () => {
      settings[field] = parse($(id).value);
      if (after) after();
      changed();
    });
  };
  select("venue", "venue", (x) => x, fillRigs);
  select("seat", "seat");
  select("rig", "rig");
  select("mode", "mode");
  select("quality", "quality");
  select("occupancy", "occupancy", Number);
  const slider = (id, field) => {
    $(id).addEventListener("input", () => {
      settings[field] = Number($(id).value);
      changed();
    });
  };
  slider("sub", "subOffsetDb");
  slider("yaw", "yawDeg");
  slider("trim", "trimDb");
  $("match").addEventListener("change", () => {
    settings.matchLevel = $("match").checked;
    changed();
  });
  $("bypass").addEventListener("change", async () => {
    const answer = await ask("offscreen", { type: "bypass", on: $("bypass").checked });
    if (answer) status = answer;
    showStatus();
  });
  $("reset").addEventListener("click", () => {
    settings = { ...DEFAULTS };
    fillRigs();
    changed();
  });
  $("toggle").addEventListener("click", toggle);
}

async function main() {
  for (const node of document.querySelectorAll("[data-i18n]")) {
    node.textContent = t(node.dataset.i18n);
  }
  document.documentElement.lang = chrome.i18n.getUILanguage();
  catalog = await (await fetch(chrome.runtime.getURL("engine/catalog.json"))).json();
  $("version").textContent = `v${catalog.version}`;
  settings = await load();
  if (!catalog.venues.some((v) => v.id === settings.venue)) settings.venue = DEFAULTS.venue;
  fillSelects();
  showSettings();
  bind();
  [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
  await refresh();
  setInterval(refresh, 300);
}

main().catch((error) => {
  $("status").textContent = t("error_prefix", String(error?.message || error));
});
