import { setTheme } from "./theme.js";
import { follow } from "./level.js";
import { clock, fileSize, setLanguage, t, timeLeft } from "./i18n.js";

const { invoke } = window.__TAURI__.core;
const { emitTo, listen } = window.__TAURI__.event;
const $ = (id) => document.getElementById(id);

/** Red, yellow, blue and white, which stand out on most screens. */
const COLOURS = [["#d92f33", 0], ["#f4be2c", 1], ["#1f7ae0", 2], ["#ffffff", 5]];

/** Below this, the time left is shown as a warning. */
const LITTLE_TIME = 10 * 60 * 1000;

let countdown;
let paused = false;
let overlays = await invoke("overlays");
let style = { tool: "pen", colour: COLOURS[0][0] };
/** Time that the reminder of a meeting stays after the recording began. */
const REMINDER_TIME = 6000;
let reminding = false;
/** Whether the panel with everything that is seldom needed is open. */
let expanded = false;

/** Opens the panel towards the side with room for it, so the pill stays under the mouse. */
async function expand(on) {
  if (on === expanded) return;
  expanded = on;
  if (on) $("bar").classList.toggle("up", await invoke("bar_opens_up"));
  renderOverlays();
}

/** Makes the window as large as the bar. */
new ResizeObserver(() => {
  const { width, height } = $("bar").getBoundingClientRect();
  invoke("fit_bar", { width, height, up: $("bar").classList.contains("up") });
}).observe($("bar"));

function label(button, text) {
  button.title = text;
  button.setAttribute("aria-label", text);
}

/** Input whose volume is being moved; the program must not move it back meanwhile. */
let moving = null;

const INPUTS = ["microphone", "system"];
const lines = Object.fromEntries(INPUTS.map((name) => [name, follow(document.querySelectorAll(`[data-heard="${name}"]`))]));
let levels = null;
/** Input that could not be turned on, until its message goes away. */
let failed = null;

function renderLevels(now) {
  levels = now;
  for (const button of document.querySelectorAll("[data-input]")) {
    const { on, muted } = levels[button.dataset.input];
    button.setAttribute("aria-pressed", String(muted));
    label(button, t(!on ? "turnOn" : muted ? "unmute" : "mute", t(button.dataset.input)));
  }
  for (const [name, { gain }] of Object.entries(levels)) {
    const slider = $(`${name}-gain`);
    if (moving !== name) slider.value = Math.round(gain * 100);
    slider.title = `${t("volume", t(name))}: ${slider.value}%`;
    slider.setAttribute("aria-label", t("volume", t(name)));
  }
}

function renderFacts(bytes, leftMs) {
  if (moving) {
    $("note").textContent = `${t("volume", t(moving))}: ${$(`${moving}-gain`).value}%`;
    return;
  }
  const left = leftMs === null ? "" : t("left", timeLeft(leftMs));
  const low = leftMs !== null && leftMs < LITTLE_TIME;
  // The time left matters more than the size once there is little.
  $("fact").textContent = reminding ? t("reminder") : failed ? t("inputFailed", t(failed)) : low ? left : fileSize(bytes);
  $("note").textContent = low ? fileSize(bytes) : left;
  $("count").title = [fileSize(bytes), left].filter(Boolean).join(", ");
  $("count").classList.toggle("low", low);
}

function write(text) {
  $("time").textContent = text;
}

/** Prepares the bar for a new recording. */
async function begin({ seconds, levels }) {
  $("fact").textContent = $("note").textContent = "";
  $("count").classList.remove("low");
  const end = performance.now() + seconds * 1000;
  const tick = () => {
    const left = Math.ceil((end - performance.now()) / 1000);
    write(left > 0 ? left : t("preparing"));
  };
  tick();
  countdown = setInterval(tick, 100);
  const { language, theme, source, remindAttendees } = await invoke("preferences");
  setLanguage(language);
  reminding = source === "meeting" && remindAttendees;
  if (reminding) $("fact").textContent = t("reminder");
  setTheme(theme);
  renderLevels(levels);
  label($("stop"), t("stop"));
  label($("hide"), t("hideControls"));
  label($("pause"), t("pause"));
  renderOverlays();
}

function renderOverlays() {
  $("script").hidden = !overlays.canPrompt || overlays.drawing;
  $("draw").hidden = !overlays.canDraw;
  $("shoot").hidden = overlays.drawing;
  // While drawing, the tools take the place of everything else.
  $("panel").hidden = !expanded;
  $("tools").hidden = !overlays.drawing;
  for (const name of ["microphone", "system"]) $(`${name}-gain`).closest(".channel").classList.toggle("aside", overlays.drawing);
  $("more").setAttribute("aria-expanded", String(expanded));
  label($("more"), t(expanded ? "lessControls" : "moreControls"));
  $("draw-name").textContent = t(overlays.drawing ? "drawEnd" : "drawShort");
  $("script-name").textContent = t("scriptShort");
  $("script").setAttribute("aria-pressed", String(overlays.prompting));
  $("draw").setAttribute("aria-pressed", String(overlays.drawing));
  label($("script"), t(overlays.prompting ? "hideScript" : "showScriptNow"));
  label($("draw"), t(overlays.drawing ? "stopDrawing" : "startDrawing"));
  label($("shoot"), t("shoot"));
  label($("undo"), t("undo"));
  label($("clear"), t("clear"));
  for (const button of document.querySelectorAll("[data-tool]")) {
    label(button, t(button.dataset.tool));
    button.setAttribute("aria-pressed", String(button.dataset.tool === style.tool));
  }
  for (const button of document.querySelectorAll("[data-colour]")) {
    label(button, t("colours").split(",")[button.dataset.name]);
    button.setAttribute("aria-pressed", String(button.dataset.colour === style.colour));
  }
}

function restyle(values) {
  style = { ...style, ...values };
  emitTo("board", "board-style", style);
  renderOverlays();
}

function show(state) {
  clearInterval(countdown);
  paused = state.phase === "recording" && state.paused;
  $("bar").dataset.phase = paused ? "paused" : state.phase;
  $("pause").disabled = state.phase !== "recording";
  $("stop").disabled = state.phase === "saving" || state.phase === "idle";
  $("pause").setAttribute("aria-pressed", String(paused));
  if (state.phase === "countdown") begin(state);
  // Seen only after a game, whose bar stays a moment longer.
  if (state.phase === "idle") write(t("done"));
  if (state.phase === "saving") write(t("saving"));
  if (state.phase === "idle" || state.phase === "saving") {
    $("fact").textContent = "";
    expand(false);
  }
  if (state.phase === "recording") {
    write(clock(state.elapsedMs));
    renderLevels(state.levels);
    if (state.elapsedMs > REMINDER_TIME) reminding = false;
    renderFacts(state.bytes, state.leftMs);
    label($("pause"), t(paused ? "resume" : "pause"));
  }
}

for (const button of document.querySelectorAll("[data-input]")) {
  button.onclick = () => {
    const muted = button.getAttribute("aria-pressed") !== "true";
    button.setAttribute("aria-pressed", String(muted));
    invoke("set_muted", { input: button.dataset.input, muted });
  };
}
for (const slider of document.querySelectorAll("[data-gain]")) {
  const input = slider.dataset.gain;
  slider.oninput = () => {
    moving = input;
    invoke("set_gain", { input, gain: slider.value / 100 });
    renderFacts(0, null);
  };
  slider.onchange = () => {
    moving = null;
    invoke("keep_gain", { input, gain: slider.value / 100 });
  };
}
for (const [colour, name] of COLOURS) {
  const button = document.createElement("button");
  Object.assign(button.dataset, { colour, name });
  button.style.setProperty("--ink", colour);
  $("colours").append(button);
}
for (const button of document.querySelectorAll("[data-tool]")) {
  button.onclick = () => restyle({ tool: button.dataset.tool });
}
for (const button of document.querySelectorAll("[data-colour]")) {
  button.onclick = () => restyle({ colour: button.dataset.colour });
}
$("undo").onclick = () => emitTo("board", "board-undo");
$("clear").onclick = () => emitTo("board", "board-clear");
$("more").onclick = () => (overlays.drawing ? invoke("set_drawing", { on: false }) : expand(!expanded));
$("draw").onclick = () => invoke("set_drawing", { on: !overlays.drawing });
$("script").onclick = () => invoke("set_prompting", { on: !overlays.prompting });
$("hide").onclick = () => invoke("hide_controls");
$("shoot").onclick = () => invoke("shoot_region");
$("pause").onclick = () => invoke("toggle_pause");
$("stop").onclick = () => invoke("stop_recording");

await listen("overlays", ({ payload }) => {
  const { drawing } = overlays;
  overlays = payload;
  renderOverlays();
  if (drawing !== overlays.drawing) expand(overlays.drawing);
});
await listen("heard", ({ payload }) => {
  for (const name of INPUTS) lines[name](levels && !levels[name].muted ? payload[name] * levels[name].gain : 0);
});
await listen("input-failed", ({ payload }) => {
  failed = payload;
  setTimeout(() => (failed = null), 5000);
});
await listen("session", ({ payload }) => show(payload));
show(await invoke("session_state"));
