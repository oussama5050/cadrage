import { setLanguage, t } from "./i18n.js";
import { setTheme } from "./theme.js";

const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const $ = (id) => document.getElementById(id);

const LINE_HEIGHT = 1.4;
const SPEEDS = { least: 4, most: 80, step: 2 };
const SIZES = { least: 16, most: 72, step: 4 };

let size = 30;
let speed = 20;
let rolling = false;
/** Exact position; the browser rounds the one of the page. */
let offset = 0;
let last = 0;
let wasRecording = false;

function label(id, key) {
  $(id).title = t(key);
  $(id).setAttribute("aria-label", t(key));
}

function render() {
  $("script").style.fontSize = `${size}px`;
  $("speed").textContent = t("linesPerMinute", speed);
  $("roll").setAttribute("aria-pressed", String(rolling));
  label("roll", rolling ? "stopRolling" : "roll");
  for (const id of ["slower", "faster", "smaller", "larger"]) label(id, id === "smaller" ? "smallerText" : id);
  label("close", "hideScript");
}

function step(now) {
  if (!rolling) return;
  offset += ((now - last) / 60000) * speed * size * LINE_HEIGHT;
  last = now;
  $("page").scrollTop = offset;
  requestAnimationFrame(step);
}

function roll(on) {
  if (on && !rolling) {
    offset = $("page").scrollTop;
    last = performance.now();
    requestAnimationFrame(step);
  }
  rolling = on;
  render();
}

const move = (value, { least, most, step }, direction) =>
  Math.min(Math.max(value + step * direction, least), most);

function restyle(change) {
  // The same words stay in view when the letters grow.
  const place = $("page").scrollTop / size;
  change();
  render();
  $("page").scrollTop = offset = place * size;
  invoke("save_script_style", { size, speed });
}

$("roll").onclick = () => roll(!rolling);
$("slower").onclick = () => restyle(() => (speed = move(speed, SPEEDS, -1)));
$("faster").onclick = () => restyle(() => (speed = move(speed, SPEEDS, 1)));
$("smaller").onclick = () => restyle(() => (size = move(size, SIZES, -1)));
$("larger").onclick = () => restyle(() => (size = move(size, SIZES, 1)));
$("close").onclick = () => invoke("set_prompting", { on: false });
$("page").addEventListener("wheel", (event) => {
  event.preventDefault();
  offset = Math.max($("page").scrollTop + event.deltaY, 0);
  $("page").scrollTop = offset;
}, { passive: false });
addEventListener("keydown", (event) => {
  if (event.code !== "Space") return;
  event.preventDefault();
  roll(!rolling);
});

listen("script", ({ payload }) => {
  setLanguage(payload.language);
  setTheme(payload.theme);
  size = payload.scriptSize;
  speed = payload.scriptSpeed;
  $("script").textContent = payload.script;
  $("page").scrollTop = offset = 0;
  wasRecording = false;
  roll(false);
});
listen("session", ({ payload }) => {
  // The text moves with the recording, unless the reader stops it.
  const recording = payload.phase === "recording" && !payload.paused;
  if (recording !== wasRecording) roll(recording);
  wasRecording = recording;
});
setLanguage((await invoke("preferences")).language);
render();
