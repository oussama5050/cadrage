import { follow } from "./level.js";
import { closePicture, exportPicture, hasPicture, labelTools, onChange, openPicture, undo } from "./editor.js";
import { openForEditing, render as renderEditing, setUpEditing, stopPreview } from "./edit.js";
import { isCompressed, openCompressor, setUpCompressor } from "./compress.js";
import { clock, explain, fileSize, language, setLanguage, t } from "./i18n.js";
import { setTheme } from "./theme.js";
import { drawMark, setUpPreview, showPreview } from "./preview.js";

const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const appWindow = window.__TAURI__.window.getCurrentWindow();
const $ = (id) => document.getElementById(id);

const INPUTS = [
  { name: "system", devices: "speakers" },
  { name: "microphone", devices: "microphones" },
];
/** Every format, whether this computer can write it or not. */
const CODECS = ["h264", "h265", "av1"];
const RATES = [30, 60, 120, 144];
/** Days to keep screenshots that were not saved. */
const HISTORY_DAYS = [7, 15, 30];
const COUNTDOWNS = [0, 3, 5, 10];
const ICONS = {
  sound: "M9 18V5l11-2v13M9 18a3 3 0 11-6 0 3 3 0 016 0zM20 16a3 3 0 11-6 0 3 3 0 016 0z",
  edit: "M8.8 6.5a2.8 2.8 0 11-5.6 0 2.8 2.8 0 015.6 0zM8.8 17.5a2.8 2.8 0 11-5.6 0 2.8 2.8 0 015.600 0zM8.4 8L20 17M8.4 16L20 7",
  compress: "M4 4l6 6M10 5v5H5M20 20l-6-6M14 19v-5h5M20 4l-6 6M14 5v5h5M4 20l6-6M10 19v-5H5",
  play: "M7 4.5v15l12-7.5z",
  openFolder: "M3 6h6l2 2.5h10V19H3z",
  rename: "M4 20l1-4.5L16.5 4 20 7.5 8.5 19z",
  remove: "M4 7h16M9 7V4h6v3M6.5 7l1 13h9l1-13",
};

let preferences = await invoke("preferences");
const defaults = await invoke("default_preferences");
let takenKeys = await invoke("taken_shortcuts");
let version = "";
let sources = { monitors: [], windows: [], speakers: [], microphones: [], codecs: [], convertCodecs: [], graphicsCard: "", processor: null };
let selectedWindow = null;
/** Window of the meeting; null records the whole screen. */
let meetingWindow = null;
let phase = "idle";
/** Cameras as the browser part of Windows lists them. */
let cameras = [];
/** Never kept between runs, so the camera only turns on when the user asks. */
let cameraOn = false;
let cameraReady = false;
let withWindows = await invoke("starts_with_windows");
let startTime = null;

/* Helpers */

function make(tag, properties = {}, ...children) {
  const element = Object.assign(document.createElement(tag), properties);
  element.append(...children);
  return element;
}

function icon(path) {
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  svg.setAttribute("viewBox", "0 0 24 24");
  const shape = document.createElementNS("http://www.w3.org/2000/svg", "path");
  shape.setAttribute("d", path);
  svg.append(shape);
  return svg;
}

let noticeTimer;
function notify(text, { problem = false, action, run } = {}) {
  clearTimeout(noticeTimer);
  $("notice").hidden = false;
  $("notice").classList.toggle("problem", problem);
  $("notice-text").textContent = text;
  $("notice-action").hidden = !action;
  $("notice-action").textContent = action ?? "";
  $("notice-action").onclick = run ?? null;
  noticeTimer = setTimeout(() => ($("notice").hidden = true), 8000);
}

const problem = (failure) => notify(explain(failure), { problem: true });

/** Saves a change; puts the old values back if it is refused. */
async function change(values) {
  const previous = preferences;
  preferences = { ...preferences, ...values };
  render();
  try {
    await invoke("save_preferences", { preferences });
    if (Object.keys(values).some((name) => name.endsWith("Shortcut"))) {
      takenKeys = await invoke("taken_shortcuts");
      renderSettings();
    }
  } catch (failure) {
    preferences = previous;
    render();
    problem(failure);
  }
}

const keyNames = (shortcut) =>
  shortcut
    .replace("Control", "Ctrl")
    .replace("Super", "Win")
    .replaceAll(/Key|Digit/g, "")
    .replaceAll("+", " + ");

/* Record page */

function activeMonitor() {
  const { monitors } = sources;
  const name = preferences.source === "region" ? preferences.region?.monitor : preferences.monitor;
  return monitors.find((monitor) => monitor.name === name) ?? monitors.find((monitor) => monitor.primary);
}

const inMeeting = () => preferences.source === "meeting";
/** Whether an input is chosen for this kind of recording. */
const wants = (name) => (inMeeting() ? preferences.meeting[name] : preferences[name].enabled);

const recordsAllScreens = () =>
  preferences.source === "screen" && preferences.allScreens && sources.monitors.length > 1;

/** Everything the screens cover on the desktop. */
function desktop() {
  const { monitors } = sources;
  const x = Math.min(...monitors.map((m) => m.x));
  const y = Math.min(...monitors.map((m) => m.y));
  return {
    x, y,
    width: Math.max(...monitors.map((m) => m.x + m.width)) - x,
    height: Math.max(...monitors.map((m) => m.y + m.height)) - y,
  };
}

/** Draws the connected screens to scale, with the recorded part framed. */
function drawMap() {
  const map = $("map");
  map.replaceChildren();
  const { monitors } = sources;
  if (!monitors.length || !map.clientWidth) return;
  const left = Math.min(...monitors.map((m) => m.x));
  const top = Math.min(...monitors.map((m) => m.y));
  const width = Math.max(...monitors.map((m) => m.x + m.width)) - left;
  const height = Math.max(...monitors.map((m) => m.y + m.height)) - top;
  const scale = Math.min(map.clientWidth / width, map.clientHeight / height);
  const place = (element, x, y, w, h) =>
    Object.assign(element.style, {
      left: `${x * scale}px`, top: `${y * scale}px`, width: `${w * scale}px`, height: `${h * scale}px`,
    });
  // Keeps the text right below the drawing when the space is taller than it.
  $("stage-hint").parentElement.style.translate = `0 ${height * scale - map.clientHeight}px`;
  const size = ({ width, height }) => make("span", { className: "size", textContent: `${width} × ${height}` });
  const active = activeMonitor();
  const together = recordsAllScreens();
  for (const monitor of monitors) {
    const used = together || monitor === active;
    const choosable = (!used || together) && preferences.source === "screen";
    const screen = make(choosable ? "button" : "div", { className: used ? "screen" : "screen unused" });
    place(screen, monitor.x - left, monitor.y - top, monitor.width, monitor.height);
    const area =
      preferences.source === "screen" ? { x: 0, y: 0, width: monitor.width, height: monitor.height } : preferences.region;
    if (used && area) {
      const frame = make("div", { className: "frame" }, size(area));
      place(frame, area.x, area.y, area.width, area.height);
      // A small screen among several has little room for its size.
      const room = area.width * scale;
      if (room < 150) frame.firstChild.style.fontSize = `${Math.max(Math.floor(room / 9), 8)}px`;
      if (preferences.source === "region") frame.style.setProperty("--inset", "0");
      screen.append(frame);
    } else {
      screen.append(size(monitor));
    }
    if (choosable) {
      screen.title = t("chooseScreen");
      screen.onclick = () => change({ monitor: monitor.name, allScreens: false });
    }
    map.append(screen);
  }
}

function drawWindows() {
  const meeting = inMeeting();
  const choices = meeting ? [{ id: null, title: t("wholeScreen") }, ...sources.windows] : sources.windows;
  const buttons = choices.map((window) => {
    const button = make("button", { textContent: window.title, title: window.title });
    button.setAttribute("aria-pressed", String(window.id === (meeting ? meetingWindow : selectedWindow)));
    button.onclick = () => {
      if (meeting) meetingWindow = window.id;
      else selectedWindow = window.id;
      render();
    };
    return button;
  });
  $("windows").replaceChildren(...buttons);
}

function fillSelect(select, options, value) {
  select.replaceChildren(...options.map(([key, text]) => new Option(text, key)));
  select.value = value;
}

function renderSound() {
  for (const { name, devices } of INPUTS) {
    const input = preferences[name];
    const list = sources[devices].map((device) => [device.id, device.name]);
    // A saved device stays selected while it is unplugged.
    if (input.deviceId && !list.some(([id]) => id === input.deviceId)) list.push([input.deviceId, "?"]);
    $(`${name}-on`).checked = isOn(name);
    fillSelect($(`${name}-device`), [["", t("defaultDevice")], ...list], input.deviceId ?? "");
    $(`${name}-device`).setAttribute("aria-label", t("device", t(name)));
    $(`${name}-on`).title = t(name);
    $(`${name}-gain`).setAttribute("aria-label", t("volume", t(name)));
    $(`${name}-gain`).value = gainOf(name) * 100;
    $(`${name}-value`).textContent = `${Math.round(gainOf(name) * 100)}%`;
    for (const part of ["device", "gain"]) $(`${name}-${part}`).disabled = !isOn(name);
  }
  const meeting = inMeeting();
  $("even-row").hidden = !meeting;
  $("even").checked = preferences.meeting.levelVoices;
  $("denoise").checked = meeting ? preferences.meeting.noiseReduction : preferences.noiseReduction;
  $("denoise").disabled = !meeting && !preferences.microphone.enabled;
  $("denoise-label").textContent = t(meeting ? "denoiseMeeting" : "denoise");
  $("tracks").checked = preferences.separateTracks;
}

/** Games keep their own frame rate, because they need more. */
const rateName = () => (preferences.source === "game" ? "gameFrameRate" : "frameRate");

function renderRecord() {
  const { source, region } = preferences;
  for (const tab of document.querySelectorAll("[data-source]")) {
    tab.setAttribute("aria-selected", String(tab.dataset.source === source));
  }
  const meeting = source === "meeting";
  const windows = source === "window" || meeting;
  const sound = source === "sound";
  const game = source === "game";
  const audible = preferences.system.enabled || preferences.microphone.enabled;
  const camera = source === "camera";
  const flat = windows || sound || game || camera;
  $("map").hidden = flat;
  $("lens").hidden = !camera;
  $("camera-start").textContent = t(cameraOn ? "cameraStop" : "cameraStart");
  $("camera-start").disabled = !cameras.length;
  $("all-screens").hidden = source !== "screen" || sources.monitors.length < 2;
  $("all-screens").textContent = t(preferences.allScreens ? "oneScreen" : "allScreens");
  $("game").hidden = !game;
  $("game-keys").textContent = keyNames(preferences.recordShortcut);
  $("formats").hidden = !sound;
  for (const button of document.querySelectorAll("[data-format]")) {
    button.setAttribute("aria-pressed", String(button.dataset.format === preferences.soundFormat));
  }
  $("shoot").hidden = sound || game;
  $("timer").hidden = game;
  $("write-script").hidden = game;
  $("camera-row").hidden = !["screen", "region", "camera"].includes(source);
  // Meetings always keep them.
  $("tracks-row").hidden = sound || meeting;
  document.querySelector(".quick").hidden = sound;
  $("windows").hidden = !windows;
  $("refresh").hidden = !windows;
  $("draw").hidden = source !== "region";
  $("draw").textContent = t(region ? "redraw" : "draw");
  $("stage-hint").textContent = {
    screen: t(recordsAllScreens() ? (desktop().width > 4096 ? "allScreensWide" : "allScreensHint") : "screenHint"),
    camera: t(!cameras.length ? "noCamera" : !cameraOn ? "cameraAlone" : cameraReady ? "cameraShown" : "cameraWaiting"),
    region: t(region ? "regionHint" : "noRegion"),
    window: t(sources.windows.length ? "windowHint" : "noWindows"),
    meeting: t("meetingHint"),
    game: t("gameHint"),
    sound: t(audible ? "soundHint" : "noSound"),
  }[source];
  if (flat) {
    $("stage-hint").parentElement.style.translate = "none";
    drawWindows();
  }
  else drawMap();

  const ready = { screen: true, meeting: true, region, window: selectedWindow, sound: audible, camera: cameraOn && cameraReady }[source];
  const waiting = phase === "scheduled";
  $("shutter").disabled = !waiting && (phase !== "idle" || !ready);
  $("shutter").textContent = t(waiting ? "cancel" : phase === "idle" ? "record" : "startingUp");
  $("schedule").disabled = $("shoot").disabled = phase !== "idle" || !ready;
  $("timer").textContent = preferences.stopAfter ? t("timerStop", preferences.stopAfter) : t("timer");
  $("stop-after").value = preferences.stopAfter || "";
  $("shutter").toggleAttribute("data-long", $("shutter").textContent.length > 8);
  $("keys").textContent = keyNames(preferences.recordShortcut);
  $("keys").hidden = waiting || game;
  $("keys-hint").hidden = game;
  $("keys-hint").textContent = waiting ? t("startsAt", time(startTime)) : t("toggleKeys");
  $("quality").value = preferences.quality;
  fillSelect($("rate"), RATES.map((rate) => [rate, t("rateValue", rate)]), preferences[rateName()]);
  fillSelect($("countdown"), COUNTDOWNS.map((s) => [s, s ? t("seconds", s) : t("none")]), preferences.countdown);
  $("clicks-row").hidden = sound || camera;
  $("clicks-on").checked = preferences.showClicks;
  for (const button of document.querySelectorAll("[data-press]")) {
    const original = $(button.dataset.press);
    button.hidden = original.hidden;
    button.disabled = original.disabled;
    button.title = original.textContent;
    button.setAttribute("aria-label", original.textContent);
  }
  document.querySelector('[data-press="timer"]').setAttribute("aria-pressed", String(preferences.stopAfter > 0));
  for (const [id, text] of [["minimize", "minimize"], ["close", "close"], ["clicks-more", "clicksMore"], ["camera-more", "cameraMore"]]) {
    $(id).title = t(text);
    $(id).setAttribute("aria-label", t(text));
  }
  renderSound();
  renderCamera();
  renderOutline();
  renderMeters();
}

const here = () => phase === "idle" && !$("record").hidden && document.hasFocus();

/** Whether the page can be seen; other windows may have the focus. */
const onView = () => !putAway && !$("record").hidden;

let listening = "";
/** Listens to the chosen inputs while the page is on view. A recording reports its own levels. */
function renderMeters() {
  const heard = (name) => (phase === "idle" && onView() && wants(name) ? { deviceId: preferences[name].deviceId } : null);
  const inputs = { system: heard("system"), microphone: heard("microphone") };
  for (const { name } of INPUTS) $(`${name}-heard`).classList.toggle("quiet", !isOn(name));
  const state = JSON.stringify(inputs);
  if (state === listening) return;
  listening = state;
  invoke("listen_to", inputs);
}

/** Levels of the recording in progress, which may differ from the preferences. */
let live = null;
const isOn = (name) => (live ? !live[name].muted : wants(name));
const gainOf = (name) => (live ? live[name].gain : preferences[name].gain);
const lines = Object.fromEntries(INPUTS.map(({ name }) => [name, follow([$(`${name}-heard`)])]));

/** Whether the window was closed and only the icon beside the clock is left. */
let putAway = false;
let shownCamera = "null";
function renderCamera() {
  const { source, region } = preferences;
  const monitor = activeMonitor();
  fillSelect($("camera-device"), cameras.map(({ deviceId, label }) => [deviceId, label || t("firstCamera")]), chosenCamera() ?? "");
  if (!cameras.length) fillSelect($("camera-device"), [["", t("noCamera")]], "");
  $("camera-device").setAttribute("aria-label", t("camera"));
  $("camera-on").checked = cameraOn;
  $("camera-on").disabled = $("camera-device").disabled = !cameras.length;
  $("camera-size").value = preferences.cameraSize;
  $("camera-mirrored").checked = preferences.cameraMirrored;
  for (const button of document.querySelectorAll("[data-shape]")) {
    button.setAttribute("aria-checked", String(button.dataset.shape === preferences.cameraShape));
  }
  let camera = null;
  if (cameraOn && monitor && ["screen", "region", "camera"].includes(source)) {
    const { x, y, width, height } = monitor;
    const bounds =
      source === "region" && region
        ? { x: x + region.x, y: y + region.y, width: region.width, height: region.height }
        : { x, y, width, height };
    camera = { mode: source === "camera" ? "alone" : "corner", device: chosenCamera(), bounds };
  }
  const state = JSON.stringify(camera);
  if (state === shownCamera) return;
  if (camera?.device !== JSON.parse(shownCamera)?.device) cameraReady = false;
  shownCamera = state;
  invoke("set_camera", { camera });
}

const chosenCamera = () =>
  (cameras.find(({ deviceId }) => deviceId === preferences.cameraDevice) ?? cameras[0])?.deviceId ?? null;

function switchCamera(on) {
  cameraOn = on;
  if (!on) cameraReady = false;
  render();
}

async function listCameras() {
  try {
    const devices = await navigator.mediaDevices.enumerateDevices();
    cameras = devices.filter(({ kind }) => kind === "videoinput");
  } catch {
    cameras = [];
  }
  renderRecord();
}

let outlined = "null";
/** Frames what will be recorded on the screen itself, while the user is in this window. */
function renderOutline() {
  const { source, region } = preferences;
  const monitor = activeMonitor();
  let bounds = null;
  // A region stays marked while it is recorded; the frame is left out of the video.
  const recording = source === "region" && ["countdown", "recording"].includes(phase);
  if (monitor && (here() || recording)) {
    const { x, y, width, height } = monitor;
    if (source === "screen") bounds = recordsAllScreens() ? desktop() : { x, y, width, height };
    if (source === "meeting" && meetingWindow === null) bounds = { x, y, width, height };
    if (source === "region" && region) bounds = { x: x + region.x, y: y + region.y, width: region.width, height: region.height };
  }
  const state = JSON.stringify(bounds);
  if (state === outlined) return;
  outlined = state;
  invoke("outline", { bounds });
}

const time = (ms) => new Intl.DateTimeFormat(language, { timeStyle: "short" }).format(ms);
const chosenWindow = () => ({ window: selectedWindow, meeting: meetingWindow })[preferences.source] ?? null;

async function record({ startAt = null, byKeys = false } = {}) {
  if (phase === "scheduled") return invoke("stop_recording");
  // A game is recorded from inside it, so only the keys can begin.
  const allowed = byKeys && preferences.source === "game" ? phase === "idle" : !$("shutter").disabled;
  if (!allowed) return;
  phase = "starting";
  render();
  try {
    await invoke("start_recording", { window: chosenWindow(), startAt });
  } catch (failure) {
    phase = "idle";
    render();
    problem(failure);
  }
}

/** Schedules the recording for the next time the clock shows the chosen time. */
function schedule() {
  const [hours, minutes] = $("start-at").value.split(":").map(Number);
  if (Number.isNaN(minutes ?? NaN)) return $("start-at").focus();
  const start = new Date();
  start.setHours(hours, minutes, 0, 0);
  if (start <= Date.now()) start.setDate(start.getDate() + 1);
  $("timer-dialog").close();
  record({ startAt: start.getTime() });
}

async function refreshSources() {
  sources = await invoke("sources");
  const isOpen = (id) => sources.windows.some((window) => window.id === id);
  if (!isOpen(selectedWindow)) selectedWindow = null;
  if (!isOpen(meetingWindow)) meetingWindow = null;
  render();
}

/* Screenshot page */

function renderScreenshot() {
  labelTools();
  const listed = historyOpen || !hasPicture();
  $("editor").hidden = listed;
  $("past").hidden = !listed;
  $("show-past").hidden = !hasPicture();
  $("show-past").textContent = t(historyOpen ? "backToPicture" : "past");
  $("shoot-hint").hidden = hasPicture();
  if (listed && !$("screenshot").hidden) renderPast();
  $("shoot-hint").textContent = t("shootHint", keyNames(preferences.screenshotShortcut));
}

const shoot = (source) => act("take_screenshot", { window: chosenWindow(), source });

/** Number of the open picture in the history. */
let pictureId = null;
/** Whether the history covers the open picture. */
let historyOpen = false;

const keepEdits = (edits) => invoke("keep_edits", { edits: JSON.stringify(edits) }).catch(problem);

async function openPast(id) {
  try {
    const edits = await invoke("open_screenshot", { id });
    await openPicture(await invoke("screenshot"), edits ? JSON.parse(edits) : {});
  } catch (error) {
    problem({ code: "history", detail: error.detail ?? error.message });
    return false;
  }
  pictureId = id;
  historyOpen = false;
  show("screenshot");
  render();
  return true;
}

/** Brings back the picture that was open when the program closed. */
async function restorePicture() {
  const id = await invoke("unfinished_screenshot").catch(problem);
  if (id && (await openPast(id))) notify(t("pictureBack"));
}

/** Deletes a picture from the history, and closes it if it is open. */
async function removePast(id) {
  const bringBack = id === pictureId && hasPicture() ? closePicture() : () => {};
  if (!(await act("remove_screenshot", { id }))) return bringBack();
  render();
  const undoIt = async () => {
    await act("restore_screenshot", { id });
    bringBack();
    render();
  };
  notify(t("discarded"), { action: t("undo"), run: undoIt });
}

function pastRow({ id, daysLeft }) {
  const open = () => openPast(id);
  const thumb = make("button", { className: "thumb", onclick: open, title: t("openPast") }, icon(ICONS.edit));
  thumb.setAttribute("aria-label", t("openPast"));
  showThumbnail(thumb, "past_thumbnail", { id });
  const left = daysLeft > 1 ? t("daysLeft", daysLeft) : t("lastDay");
  const details = make("div", {}, make("div", { className: "name", textContent: date(id) }), make("div", { className: "facts", textContent: left }));
  const go = make("button", { className: "action quiet", textContent: t("open"), onclick: open });
  return make("li", {}, thumb, details, make("div", { className: "tools" }, go, tool("remove", () => removePast(id))));
}

let shownPast = "";
let pastRequest = 0;
async function renderPast() {
  const mine = ++pastRequest;
  const past = await invoke("past_screenshots").catch(() => []);
  // An older answer that arrives late must not hide a newer picture.
  if (mine !== pastRequest) return;
  $("past-hint").textContent = past.length ? t("pastHint", preferences.historyDays) : t("pastEmpty", preferences.historyDays);
  // Drawing the same list again would make the pictures flicker.
  const state = JSON.stringify([past, language]);
  if (state === shownPast) return;
  shownPast = state;
  $("past-list").replaceChildren(...past.map(pastRow));
}

async function savePicture() {
  const png = await (await exportPicture()).arrayBuffer();
  try {
    const path = await invoke("save_screenshot", png);
    await invoke("remove_screenshot", { id: pictureId });
    notify(t("pictureSaved"), { action: t("openFolder"), run: () => act("reveal_recording", { path }) });
  } catch (failure) {
    problem(failure);
  }
}

async function copyPicture() {
  try {
    await navigator.clipboard.write([new ClipboardItem({ "image/png": exportPicture() })]);
    notify(t("copied"));
  } catch (error) {
    problem({ code: "copy", detail: error.message });
  }
}

/* Text in a picture */

let textLanguages = [];

const languageName = (tag) => {
  const { language: code, script } = new Intl.Locale(tag);
  return new Intl.DisplayNames(language, { type: "language" }).of(script ? `${code}-${script}` : code);
};

async function readText() {
  const tag = $("text-language").value;
  $("found-text").value = "";
  $("text-hint").textContent = t("reading");
  $("copy-text").disabled = true;
  try {
    const png = await (await exportPicture()).arrayBuffer();
    const text = await invoke("read_picture", png, { headers: { language: tag } });
    // Another language may have been chosen meanwhile.
    if (tag !== $("text-language").value) return;
    $("found-text").value = text;
    $("found-text").scrollTop = 0;
    $("copy-text").disabled = !text;
    $("text-hint").textContent = t(text ? "checkText" : "noText");
  } catch (failure) {
    $("text-hint").textContent = explain(failure);
  }
}

async function openText() {
  textLanguages = await invoke("readable_languages");
  if (!textLanguages.length) return problem({ code: "noReader" });
  const starts = (code) => textLanguages.find((tag) => tag.startsWith(code));
  const saved = textLanguages.find((tag) => tag === preferences.textLanguage);
  fillSelect($("text-language"), textLanguages.map((tag) => [tag, languageName(tag)]), saved ?? starts(language) ?? starts("en") ?? textLanguages[0]);
  $("text-dialog").showModal();
  readText();
}

async function copyText() {
  try {
    await navigator.clipboard.writeText($("found-text").value);
    $("text-hint").textContent = t("textCopied");
  } catch (error) {
    $("text-hint").textContent = explain({ code: "copyText", detail: error.message });
  }
}

/* Files page */

const date = (ms) => new Intl.DateTimeFormat(language, { dateStyle: "medium", timeStyle: "short" }).format(ms);

function tool(key, run) {
  const button = make("button", { className: "icon", title: t(key), onclick: run }, icon(ICONS[key]));
  button.setAttribute("aria-label", t(key));
  return button;
}

async function act(command, values) {
  try {
    await invoke(command, values);
    $("notice").hidden = true;
    return true;
  } catch (failure) {
    problem(failure);
    return false;
  }
}

/** Loads each small picture when it comes near the visible part of its list. */
const nearby = new IntersectionObserver(
  (entries) => {
    for (const { target, isIntersecting } of entries) {
      if (!isIntersecting) continue;
      nearby.unobserve(target);
      target.load();
    }
  },
  { rootMargin: "200px" },
);

/** Puts a small picture in `place`; its icon stays when Windows has none. */
function showThumbnail(place, command, values) {
  place.load = async () => {
    const bytes = await invoke(command, values).catch(() => null);
    if (!bytes) return;
    // Only the size on the screen is kept, because Windows gives much larger pictures.
    const full = await createImageBitmap(new Blob([bytes], { type: "image/bmp" }));
    const scale = Math.min(1, (place.clientWidth * devicePixelRatio) / full.width, (place.clientHeight * devicePixelRatio) / full.height);
    const width = Math.max(1, Math.round(full.width * scale));
    const height = Math.max(1, Math.round(full.height * scale));
    const small = await createImageBitmap(full, { resizeWidth: width, resizeHeight: height, resizeQuality: "medium" });
    full.close();
    const canvas = make("canvas", { width, height });
    canvas.getContext("bitmaprenderer").transferFromImageBitmap(small);
    place.replaceChildren(canvas);
  };
  nearby.observe(place);
}

function recordingRow(file) {
  const { path } = file;
  if (choosing) return choiceRow(file);
  const isSound = file.kind === "mp3" || file.kind === "wav";
  const play = () => act("open_recording", { path });
  const edit = async () => {
    show("edit");
    await openForEditing(path, { replace: true });
  };
  const compress = () => openCompressor([path], sources).catch(problem);
  const thumb = make("button", { className: "thumb", onclick: play, title: t("play") }, icon(ICONS[isSound ? "sound" : "play"]));
  thumb.setAttribute("aria-label", t("play"));
  if (!isSound) showThumbnail(thumb, "thumbnail", { path });
  const facts = [file.kind.toUpperCase(), date(file.modifiedMs), file.durationMs ? clock(file.durationMs) : null, fileSize(file.bytes)];
  const name = make("div", { className: "name", textContent: file.name, title: file.name });
  const details = make(
    "div", {}, name,
    make("div", { className: "facts" }, ...facts.filter(Boolean).map((text) => make("span", { textContent: text }))),
  );
  const tools = make("div", { className: "tools" });
  const row = make("li", {}, thumb, details, tools);

  const reset = () => {
    name.replaceChildren(file.name);
    tools.replaceChildren(
      tool("play", play),
      ...(file.kind === "png" ? [] : [tool("edit", edit)]),
      ...(file.kind === "mp4" ? [tool("compress", compress)] : []),
      tool("openFolder", () => act("reveal_recording", { path })),
      tool("rename", rename),
      tool("remove", remove),
    );
  };
  const choices = (label, className, run) => {
    const go = make("button", { className: `action ${className}`, textContent: label, onclick: run });
    tools.replaceChildren(go, make("button", { className: "action quiet", textContent: t("cancel"), onclick: reset }));
    return go;
  };
  function rename() {
    const field = make("input", { className: "text", value: file.name });
    field.setAttribute("aria-label", t("rename"));
    const save = async () => {
      if (await act("rename_recording", { path, name: field.value })) renderRecordings();
    };
    field.onkeydown = ({ key }) => {
      if (key === "Enter") save();
      if (key === "Escape") reset();
    };
    name.replaceChildren(field);
    choices(t("save"), "", save);
    field.select();
  }
  function remove() {
    choices(t("confirmRemove"), "danger", async () => {
      if (await act("recycle_recording", { path })) renderRecordings();
    }).focus();
  }
  reset();
  return row;
}

/** Paths of the videos to compress together; `null` unless the user is choosing. */
let choosing = null;
/** The videos in the list while the user is choosing. */
let choosable = [];

function choiceRow(file) {
  const box = make("input", { type: "checkbox", className: "choice", checked: choosing.has(file.path) });
  box.setAttribute("aria-label", file.name);
  box.onchange = () => {
    if (box.checked) choosing.add(file.path);
    else choosing.delete(file.path);
    renderChoosing();
  };
  const thumb = make("div", { className: "thumb" }, icon(ICONS.play));
  showThumbnail(thumb, "thumbnail", { path: file.path });
  const facts = [date(file.modifiedMs), file.durationMs ? clock(file.durationMs) : null, fileSize(file.bytes)];
  const details = make(
    "div", {},
    make("div", { className: "name", textContent: file.name, title: file.name }),
    make("div", { className: "facts" }, ...facts.filter(Boolean).map((text) => make("span", { textContent: text }))),
  );
  const row = make("li", { className: "choosable" }, thumb, details, box);
  // Must not return false, because that would undo a click on the box itself.
  row.onclick = ({ target }) => {
    if (target !== box) box.click();
  };
  return row;
}

/** Videos that "all" stands for: compressing one twice would only make it look worse. */
const fresh = () => choosable.filter(({ name }) => !isCompressed(name));

function renderChoosing() {
  $("choosing").hidden = !choosing;
  $("choose-several").hidden = $("compress-file").hidden = Boolean(choosing);
  if (!choosing) return;
  const chosen = choosable.filter(({ path }) => choosing.has(path));
  const bytes = chosen.reduce((sum, file) => sum + file.bytes, 0);
  const all = fresh();
  const complete = all.length > 0 && all.every(({ path }) => choosing.has(path));
  $("choose-all").checked = complete;
  $("choose-all").indeterminate = !complete && chosen.length > 0;
  $("choose-all").disabled = !all.length;
  const text = chosen.length ? t("chosen", chosen.length, fileSize(bytes)) : t("chosenNone");
  $("chosen").textContent = complete && all.length < choosable.length ? `${text}. ${t("chosenRest")}` : text;
  $("compress-chosen").disabled = !chosen.length;
}

function choose(paths) {
  choosing = paths;
  renderRecordings();
}

/** File extensions of each part of the list. */
const KINDS = { all: [], videos: ["mp4"], sounds: ["mp3", "wav"], pictures: ["png"] };
let shownKind = "all";

async function renderRecordings() {
  const files = await invoke("recordings");
  choosable = files.filter(({ kind }) => kind === "mp4");
  const shown = choosing
    ? choosable
    : files.filter(({ kind }) => KINDS[shownKind].includes(kind) || shownKind === "all");
  for (const button of document.querySelectorAll("[data-kind]")) {
    const { kind } = button.dataset;
    const count = kind === "all" ? files.length : files.filter((file) => KINDS[kind].includes(file.kind)).length;
    button.textContent = `${t(kind === "all" ? "allFiles" : kind)} (${count})`;
    button.setAttribute("aria-selected", String(kind === shownKind));
  }
  $("reel").replaceChildren(...shown.map(recordingRow));
  renderChoosing();
  $("choose-several").disabled = choosable.length < 2;
  $("kinds").hidden = !files.length || Boolean(choosing);
  $("none-of-kind").hidden = !files.length || shown.length > 0;
  $("empty").hidden = files.length > 0;
}

/* Settings page */

let capturing = null;

function renderSettings() {
  $("folder").textContent = $("folder").title = preferences.folder;
  $("picture-folder").textContent = $("picture-folder").title = preferences.pictureFolder;
  for (const button of document.querySelectorAll("[data-reset]")) {
    const name = button.dataset.reset;
    button.hidden = preferences[name] === defaults[name];
    button.title = t("useDefault", name.endsWith("Shortcut") ? keyNames(defaults[name]) : defaults[name]);
    button.setAttribute("aria-label", button.title);
  }
  for (const button of document.querySelectorAll("[data-look]")) {
    button.setAttribute("aria-checked", String(button.dataset.look === preferences.theme));
  }
  $("language").value = language;
  $("beside-clock").checked = preferences.stayBesideClock;
  $("with-windows").checked = withWindows;
  $("cursor").checked = preferences.showCursor;
  const mark = preferences.showClicks ? preferences.clickStyle : "";
  for (const button of document.querySelectorAll("[data-mark]")) {
    button.setAttribute("aria-checked", String(button.dataset.mark === mark));
  }
  $("preview").setAttribute("aria-label", t("previewHint"));
  showPreview(!$("settings").hidden, { clicks: mark || null, keys: preferences.showKeys });
  $("show-keys").checked = preferences.showKeys;
  fillSelect($("history-days"), HISTORY_DAYS.map((days) => [days, t("days", days)]), preferences.historyDays);
  $("keep-cancelled").checked = preferences.keepCancelled;
  $("game-mode").checked = preferences.gameMode;
  $("remind").checked = preferences.remindAttendees;
  // Null means that there is none; the choice is kept for when there is one again.
  const card = sources.graphicsCard;
  const engine = card === null ? "processor" : preferences.engine;
  $("engine").value = engine;
  $("engine").options[0].disabled = card === null;
  $("engine").options[0].textContent = card === null ? t("cardMissing") : card ? t("cardNamed", card) : t("card");
  $("engine").options[1].textContent = sources.processor ? t("processorNamed", sources.processor) : t("processor");
  $("engine-hint").textContent = t(card === null ? "engineOnly" : engine === "processor" ? "engineSlow" : "engineFast");
  const works = (name) => name === "h264" || (engine === "graphicsCard" && sources.codecs.includes(name));
  const codec = works(preferences.codec) ? preferences.codec : "h264";
  const missing = engine === "processor" ? "codecNeedsCard" : "codecMissing";
  fillSelect($("codec"), CODECS.map((name) => [name, works(name) ? t(name) : t(missing, t(name))]), codec);
  for (const option of $("codec").options) option.disabled = !works(option.value);
  $("codec-hint").textContent = `${t(codec === "h264" ? "codecSafe" : "codecSmall")} ${works("av1") || engine === "processor" ? "" : t("av1Why")}`;
  // A recording that begins meanwhile must not undo what is being typed.
  if (document.activeElement !== $("script")) $("script").value = preferences.script;
  $("show-script").checked = preferences.showScript;
  for (const button of document.querySelectorAll("[data-shortcut]")) {
    const active = capturing === button.dataset.shortcut;
    button.classList.toggle("capturing", active);
    const refused = !active && takenKeys.includes(button.dataset.shortcut);
    button.classList.toggle("refused", refused);
    const keys = keyNames(preferences[button.dataset.shortcut]);
    button.textContent = active ? t("pressKeys") : refused ? t("takenKeys", keys) : keys;
    button.title = t("changeKeys");
  }
}

addEventListener("keydown", (event) => {
  if (!capturing) return;
  event.preventDefault();
  if (/^(Control|Shift|Alt|Meta)/.test(event.code)) return;
  const name = capturing;
  capturing = null;
  const modifiers = [
    [event.ctrlKey, "Control"], [event.altKey, "Alt"], [event.shiftKey, "Shift"], [event.metaKey, "Super"],
  ].filter(([held]) => held).map(([, key]) => key);
  // A plain letter would stop working in every other program.
  if (event.code === "Escape" || (!modifiers.length && !/^F\d+$/.test(event.code))) return renderSettings();
  const keys = [...modifiers, event.code].join("+");
  const isUsed = Object.keys(defaults).some((other) => other.endsWith("Shortcut") && other !== name && preferences[other] === keys);
  if (isUsed) {
    renderSettings();
    return problem({ code: "sameKeys" });
  }
  change({ [name]: keys });
});

/* Wiring */

function render() {
  setTheme(preferences.theme);
  setLanguage(preferences.language);
  $("version").textContent = t("version", version);
  $("brand").title = t("about");
  renderRecord();
  renderScreenshot();
  renderEditing();
  renderSettings();
}

function show(page) {
  $("notice").hidden = true;
  if (page !== "edit") stopPreview();
  for (const button of document.querySelectorAll("[data-page]")) {
    const current = button.dataset.page === page;
    if (current) button.setAttribute("aria-current", "page");
    else button.removeAttribute("aria-current");
    $(button.dataset.page).hidden = !current;
  }
  renderSettings();
  renderOutline();
  renderMeters();
  choosing = null;
  // Pictures of a long list need much memory.
  if (page !== "recordings") $("reel").replaceChildren();
  if (page === "recordings") renderRecordings();
  else if (page === "screenshot") renderScreenshot();
  else if (page === "record") refreshSources();
}

for (const button of document.querySelectorAll("[data-page]")) button.onclick = () => show(button.dataset.page);
$("language").onchange = ({ target }) => change({ language: target.value });
$("beside-clock").onchange = ({ target }) => change({ stayBesideClock: target.checked });
$("with-windows").onchange = async ({ target }) => {
  try {
    await invoke("start_with_windows", { on: target.checked });
  } catch (failure) {
    problem(failure);
  }
  withWindows = await invoke("starts_with_windows");
  renderSettings();
};
$("all-screens").onclick = () => change({ allScreens: !preferences.allScreens });
$("camera-on").onchange = ({ target }) => switchCamera(target.checked);
$("camera-start").onclick = () => switchCamera(!cameraOn);
$("camera-device").onchange = ({ target }) => change({ cameraDevice: target.value });
$("camera-more").onclick = () => $("camera-dialog").showModal();
$("camera-close").onclick = () => $("camera-dialog").close();
$("camera-size").oninput = ({ target }) => change({ cameraSize: Number(target.value) });
$("camera-mirrored").onchange = ({ target }) => change({ cameraMirrored: target.checked });
for (const button of document.querySelectorAll("[data-shape]")) {
  button.onclick = () => change({ cameraShape: button.dataset.shape });
}
navigator.mediaDevices?.addEventListener("devicechange", listCameras);
for (const tab of document.querySelectorAll("[data-source]")) {
  tab.onclick = () => {
    change({ source: tab.dataset.source });
    refreshSources();
  };
}
const changeMeeting = (values) => change({ meeting: { ...preferences.meeting, ...values } });
for (const { name } of INPUTS) {
  const update = (values) => change({ [name]: { ...preferences[name], ...values } });
  $(`${name}-on`).onchange = async ({ target }) => {
    if (live) await invoke("set_muted", { input: name, muted: !target.checked });
    if (inMeeting()) changeMeeting({ [name]: target.checked });
    else update({ enabled: target.checked });
  };
  $(`${name}-device`).onchange = ({ target }) => update({ deviceId: target.value || null });
  $(`${name}-gain`).oninput = ({ target }) => ($(`${name}-value`).textContent = `${target.value}%`);
  $(`${name}-gain`).onchange = async ({ target }) => {
    const gain = target.value / 100;
    if (live) await invoke("set_gain", { input: name, gain });
    update({ gain });
  };
}
for (const button of document.querySelectorAll("[data-shortcut]")) {
  button.onclick = () => {
    capturing = button.dataset.shortcut;
    renderSettings();
  };
  button.onblur = () => {
    capturing = null;
    renderSettings();
  };
}
$("denoise").onchange = ({ target }) =>
  inMeeting() ? changeMeeting({ noiseReduction: target.checked }) : change({ noiseReduction: target.checked });
$("even").onchange = ({ target }) => changeMeeting({ levelVoices: target.checked });
$("remind").onchange = ({ target }) => change({ remindAttendees: target.checked });
$("tracks").onchange = ({ target }) => change({ separateTracks: target.checked });
$("quality").onchange = ({ target }) => change({ quality: target.value });
$("rate").onchange = ({ target }) => change({ [rateName()]: Number(target.value) });
$("countdown").onchange = ({ target }) => change({ countdown: Number(target.value) });
$("cursor").onchange = ({ target }) => change({ showCursor: target.checked });
for (const button of document.querySelectorAll("[data-mark]")) {
  const { mark } = button.dataset;
  const context = button.querySelector("canvas").getContext("2d");
  if (!mark) {
    context.strokeStyle = "#8a9f9d";
    context.lineWidth = 4;
    context.arc(34, 34, 18, 0, 2 * Math.PI);
    context.moveTo(22, 22);
    context.lineTo(46, 46);
    context.stroke();
  } else drawMark(context, mark, { x: 34, y: 34, size: 22, progress: { ring: 0.4, focus: 0.45, sparks: 0.25 }[mark] });
  button.onclick = () => change(mark ? { showClicks: true, clickStyle: mark } : { showClicks: false });
}
setUpPreview($("preview"));

/* Parts that only the compact theme shows */
for (const button of document.querySelectorAll("[data-look]")) {
  button.onclick = () => change({ theme: button.dataset.look });
}
$("minimize").onclick = () => appWindow.minimize();
$("close").onclick = () => appWindow.close();
for (const button of document.querySelectorAll("[data-press]")) button.onclick = () => $(button.dataset.press).click();
$("clicks-on").onchange = ({ target }) => change({ showClicks: target.checked });
$("clicks-more").onclick = () => {
  show("settings");
  $("clicks-label").scrollIntoView();
};
const LINKS = {
  edit: () => show("edit"),
  compress: () => show("recordings"),
  clean: () => {
    $("clean").checked = true;
    show("edit");
  },
  region: () => $("shoot-region").click(),
  scroll: () => $("shoot-page").click(),
  past: () => {
    historyOpen = true;
    show("screenshot");
  },
};
for (const button of document.querySelectorAll("[data-tool-link]")) button.onclick = LINKS[button.dataset.toolLink];

// The names of keys in the video follow the language, so it must be a definite one.
$("history-days").onchange = ({ target }) => change({ historyDays: Number(target.value) });
$("keep-cancelled").onchange = ({ target }) => change({ keepCancelled: target.checked });
$("game-mode").onchange = ({ target }) => change({ gameMode: target.checked });
$("show-keys").onchange = ({ target }) => change({ showKeys: target.checked, language });
$("engine").onchange = ({ target }) => change({ engine: target.value });
$("codec").onchange = ({ target }) => change({ codec: target.value });
$("script").onchange = ({ target }) => change({ script: target.value });
$("show-script").onchange = ({ target }) => change({ showScript: target.checked });
$("write-script").onclick = () => $("script-dialog").showModal();
$("script-close").onclick = () => $("script-dialog").close();
$("shutter").onclick = () => record();
$("timer").onclick = () => $("timer-dialog").showModal();
$("timer-close").onclick = () => $("timer-dialog").close();
$("stop-after").onchange = ({ target }) =>
  change({ stopAfter: Math.min(Math.max(Math.round(target.valueAsNumber) || 0, 0), 1440) });
$("schedule").onclick = schedule;
for (const button of document.querySelectorAll("[data-format]")) {
  button.onclick = () => change({ soundFormat: button.dataset.format });
}
$("shoot").onclick = () => shoot(null);
$("shoot-screen").onclick = () => shoot("screen");
$("shoot-region").onclick = () =>
  act("open_picker", { monitor: activeMonitor()?.name ?? null, purpose: "screenshot" });
$("shoot-page").onclick = () =>
  act("open_picker", { monitor: activeMonitor()?.name ?? null, purpose: "scroll" });
$("read").onclick = openText;
$("text-language").onchange = ({ target }) => {
  change({ textLanguage: target.value });
  readText();
};
$("copy-text").onclick = copyText;
$("text-close").onclick = () => $("text-dialog").close();
$("save-picture").onclick = savePicture;
$("copy").onclick = copyPicture;
$("discard").onclick = () => removePast(pictureId);
$("show-past").onclick = () => {
  historyOpen = !historyOpen;
  render();
};
onChange(keepEdits);
addEventListener("keydown", (event) => {
  if (!event.ctrlKey || event.shiftKey || event.altKey || $("editor").hidden || $("screenshot").hidden) return;
  if ($("text-dialog").open) return;
  const run = { KeyZ: undo, KeyC: copyPicture, KeyS: savePicture }[event.code];
  if (!run) return;
  event.preventDefault();
  run();
});
$("refresh").onclick = refreshSources;
for (const button of document.querySelectorAll("[data-kind]")) {
  button.onclick = () => {
    shownKind = button.dataset.kind;
    renderRecordings();
  };
}
$("start-one").onclick = () => show("record");
$("draw").onclick = () => invoke("open_picker", { monitor: activeMonitor()?.name ?? null, purpose: "record" }).catch(problem);
const FOLDERS = { recordings: "folder", pictures: "pictureFolder" };
for (const button of document.querySelectorAll("[data-change-folder]")) {
  const name = button.dataset.changeFolder;
  button.onclick = async () => {
    const folder = await invoke("choose_folder", { name });
    if (folder) change({ [FOLDERS[name]]: folder });
  };
}
for (const button of document.querySelectorAll("[data-open-folder]")) {
  button.onclick = () => act("open_folder", { name: button.dataset.openFolder });
}
for (const button of document.querySelectorAll("[data-web]")) {
  button.onclick = () => act("open_web_page", { page: button.dataset.web });
}
$("brand").onclick = () => {
  show("settings");
  $("about").scrollIntoView();
};
for (const button of document.querySelectorAll("[data-reset]")) {
  const name = button.dataset.reset;
  button.onclick = () => change({ [name]: defaults[name] });
}
$("choose-several").onclick = () => choose(new Set());
$("choose-none").onclick = () => choose(null);
$("choose-all").onchange = ({ target }) => choose(new Set(target.checked ? fresh().map(({ path }) => path) : []));
$("compress-chosen").onclick = () => {
  const paths = choosable.map(({ path }) => path).filter((path) => choosing.has(path));
  openCompressor(paths, sources).catch(problem);
};
$("compress-file").onclick = () => openCompressor(null, sources).catch(problem);
new ResizeObserver(drawMap).observe($("map"));
addEventListener("blur", () => {
  renderOutline();
  renderMeters();
});
addEventListener("focus", () => {
  putAway = false;
  renderOutline();
  renderMeters();
  if (!$("record").hidden && phase === "idle") refreshSources();
  if (!$("recordings").hidden && !$("reel").children.length) renderRecordings();
  // The days left may have changed.
  if (!$("screenshot").hidden) renderScreenshot();
});

setUpCompressor({ done: () => choose(null), open: (path) => act("open_recording", { path }) });
setUpEditing({
  problem,
  saved: (path) => notify(t("editSaved"), { action: t("play"), run: () => act("open_recording", { path }) }),
});

listen("heard", ({ payload }) => {
  for (const { name } of INPUTS) lines[name](isOn(name) ? payload[name] * gainOf(name) : 0);
});
listen("input-failed", ({ payload }) => problem({ code: "input", detail: payload }));
listen("put-away", () => {
  putAway = true;
  $("reel").replaceChildren();
  switchCamera(false);
  renderMeters();
});
listen("camera-allowed", listCameras);
listen("camera-shown", () => {
  cameraReady = true;
  render();
});
listen("camera-failed", ({ payload }) => {
  switchCamera(false);
  problem({ code: "cameraBusy", detail: payload });
});
listen("history", () => renderScreenshot());
listen("record-shortcut", () => record({ byKeys: true }));
listen("preferences", ({ payload }) => {
  preferences = payload;
  render();
});
listen("screenshot", async ({ payload: { id, remark } }) => {
  await openPicture(await invoke("screenshot"));
  pictureId = id;
  historyOpen = false;
  show("screenshot");
  render();
  if (remark) notify(t(remark));
});
listen("region", ({ payload }) => {
  if (payload) change({ region: payload, source: "region" });
});
listen("session", ({ payload }) => {
  const before = JSON.stringify(live);
  live = payload.levels ?? null;
  if (payload.phase === phase) {
    if (JSON.stringify(live) !== before) renderRecord();
    return;
  }
  phase = payload.phase;
  startTime = payload.startMs ?? null;
  render();
});
listen("saved", ({ payload: { path, diskFull } }) => {
  shownKind = "all";
  show("recordings");
  notify(t(diskFull ? "savedFull" : "saved"), { action: t("play"), run: () => act("open_recording", { path }) });
});
listen("failed", ({ payload }) => problem(payload));

// The rest of the sources takes a moment the first time.
sources.monitors = await invoke("screens");
version = await invoke("version");
render();
listCameras();
await restorePicture();
await refreshSources();
if (takenKeys.length) {
  notify(t("keysTaken"), { problem: true, action: t("chooseKeys"), run: () => show("settings") });
}
