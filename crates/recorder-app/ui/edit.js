import { clock, t } from "./i18n.js";

const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const $ = (id) => document.getElementById(id);

/** Shortest part, in seconds. */
const SHORTEST = 0.1;

/** Opened files by path. */
const files = new Map();
/** Parts in playing order: { path, start, end } in seconds. */
let parts = [];
let selected = 0;
/** Position of the playhead in the result, in seconds. */
let position = 0;
let past = [];
let playing = false;
let exporting = false;
let hooks;
/** What to do with the original sounds, if the recording kept them. */
let voices = {
  system: { volume: "auto", gain: 1, clean: true },
  microphone: { volume: "auto", gain: 1, clean: true },
};
/** Seconds of sound before the playhead, so that the automatic volume has settled when it is heard. */
const LEAD = 5;
const SAMPLE = 12;
/** Sound that plays instead of that of the video; null while it is being made. */
let sample;
let sampling = 0;

const player = $("player");
const length = (part) => part.end - part.start;
const total = () => parts.reduce((sum, part) => sum + length(part), 0);
const startOf = (index) => parts.slice(0, index).reduce((sum, part) => sum + length(part), 0);
const limit = (value, low, high) => Math.min(Math.max(value, low), high);
const tenths = (seconds) => `${clock(seconds * 1000 + 0.5)}.${Math.floor((seconds + 0.0005) * 10) % 10}`;

/** Index of the part at a position in the result. */
function partAt(at) {
  let left = at;
  for (const [index, part] of parts.entries()) {
    // Sums of fractions are slightly off, so the very end already counts as the next part.
    if (left < length(part) - 0.001) return index;
    left -= length(part);
  }
  return parts.length - 1;
}

function remember() {
  past.push({ parts: parts.map((part) => ({ ...part })), selected, position });
}

export function undoEdit() {
  const last = past.pop();
  if (!last) return;
  ({ parts, selected, position } = last);
  seek(position);
}

/* Preview */

function load(part, at) {
  const source = window.__TAURI__.core.convertFileSrc(part.path);
  if (player.dataset.path !== part.path) {
    player.dataset.path = part.path;
    player.src = source;
  }
  player.currentTime = at;
}

function seek(at, { select = true } = {}) {
  if (sample !== undefined) stop();
  position = limit(at, 0, total());
  if (!parts.length) {
    stop();
    player.removeAttribute("src");
    delete player.dataset.path;
    return render();
  }
  const index = partAt(position);
  if (select) selected = index;
  const part = parts[index];
  // The very end shows the last picture, not the one after it.
  load(part, Math.min(part.start + position - startOf(index), part.end - 0.001));
  // Pausing before it has started is not a problem.
  if (playing) player.play().catch(() => {});
  render();
}

function stop() {
  playing = false;
  endSample();
  player.pause();
}

export function togglePlay() {
  if (!parts.length) return;
  if (playing) {
    stop();
    return render();
  }
  stop();
  playing = true;
  seek(position >= total() - 0.05 ? 0 : position);
  requestAnimationFrame(follow);
}

/** Moves the playhead with the player and jumps from part to part. */
function follow() {
  if (!playing) return;
  const index = partAt(position);
  const part = parts[index];
  if (!player.seeking) {
    if (player.currentTime >= part.end - 0.01 || player.ended) {
      if (sample) {
        stop();
        return render();
      }
      const next = startOf(index + 1);
      if (index + 1 === parts.length) {
        stop();
        position = total();
        return render();
      }
      seek(next);
    } else {
      position = startOf(index) + Math.max(player.currentTime - part.start, 0);
      selected = index;
      movePlayhead();
    }
  }
  requestAnimationFrame(follow);
}

/* Voices */

const canAdjust = () => parts.length > 0 && parts.every(({ path }) => files.get(path).hasVoices);
const adjusts = () => canAdjust() && $("voices-on").checked;

function endSample() {
  sampling++;
  sample?.pause();
  sample = undefined;
  player.muted = false;
}

/** Plays a few seconds from the playhead as they would be saved. */
async function listenToVoices() {
  if (sample !== undefined) {
    stop();
    return render();
  }
  stop();
  if (position >= total() - 0.5) seek(0);
  const index = partAt(position);
  const part = parts[index];
  const at = part.start + position - startOf(index);
  const start = Math.max(at - LEAD, 0);
  const mine = ++sampling;
  sample = null;
  render();
  let path;
  try {
    path = await invoke("sample_voices", { part: { path: part.path, start, end: Math.min(at + SAMPLE, part.end) }, voices });
  } catch (failure) {
    if (mine !== sampling) return;
    endSample();
    render();
    return hooks.problem(failure);
  }
  if (mine !== sampling) return;
  sample = new Audio(window.__TAURI__.core.convertFileSrc(path));
  sample.currentTime = at - start;
  sample.onended = () => {
    stop();
    render();
  };
  player.muted = true;
  playing = true;
  await Promise.all([sample.play(), player.play()]).catch(() => {});
  render();
  requestAnimationFrame(follow);
}

/** Builds the controls of one sound. */
function voiceRow(row) {
  const name = row.dataset.voice;
  const set = (values) => {
    voices = { ...voices, [name]: { ...voices[name], ...values } };
    if (sample !== undefined) stop();
    render();
  };
  const title = document.createElement("b");
  const volume = document.createElement("select");
  for (const key of ["auto", "manual", "original"]) volume.append(new Option("", key));
  volume.onchange = () => set({ volume: volume.value });
  const gain = Object.assign(document.createElement("input"), { type: "range", min: 0, max: 400, step: 10 });
  const value = document.createElement("output");
  gain.oninput = () => (value.textContent = `${gain.value}%`);
  gain.onchange = () => set({ gain: gain.value / 100 });
  const clean = Object.assign(document.createElement("input"), { type: "checkbox", className: "switch", id: `clean-${name}` });
  clean.onchange = () => set({ clean: clean.checked });
  const cleanLabel = Object.assign(document.createElement("label"), { htmlFor: clean.id });
  row.append(title, volume, gain, value, clean, cleanLabel);
  return () => {
    const who = t(name === "system" ? "others" : "you");
    title.textContent = who;
    for (const option of volume.options) option.textContent = t(`${option.value}Volume`);
    volume.value = voices[name].volume;
    volume.setAttribute("aria-label", t("volume", who));
    gain.setAttribute("aria-label", t("volume", who));
    gain.value = voices[name].gain * 100;
    value.textContent = `${gain.value}%`;
    // Kept in place, so nothing jumps when the choice changes.
    gain.style.visibility = value.style.visibility = voices[name].volume === "manual" ? "visible" : "hidden";
    clean.checked = voices[name].clean;
    cleanLabel.textContent = t("cleanShort");
  };
}
const voiceRows = [...document.querySelectorAll("[data-voice]")].map(voiceRow);

function renderVoices() {
  const on = adjusts();
  $("voices").hidden = !canAdjust();
  $("clean-row").hidden = on;
  $("listen").hidden = !on;
  $("listen").textContent = t(sample === null ? "preparing" : sample ? "stop" : "listen");
  for (const row of document.querySelectorAll("[data-voice]")) row.hidden = !on;
  for (const update of voiceRows) update();
}

/* Timeline */

const percent = (seconds) => `${(seconds / total()) * 100}%`;

function movePlayhead() {
  $("playhead").style.left = percent(position);
  $("position").textContent = `${tenths(position)} / ${tenths(total())}`;
  for (const [index, element] of [...$("strip").querySelectorAll(".part")].entries()) {
    element.classList.toggle("selected", index === selected);
  }
}

/** Handle that moves one end of a part. */
function trimmer(index, edge) {
  const part = parts[index];
  const handle = document.createElement("div");
  handle.className = `trimmer ${edge}`;
  handle.tabIndex = 0;
  handle.setAttribute("role", "slider");
  handle.setAttribute("aria-label", t(edge === "start" ? "trimStart" : "trimEnd"));
  handle.setAttribute("aria-valuenow", part[edge].toFixed(1));
  handle.setAttribute("aria-valuetext", tenths(part[edge]));
  const [low, high] =
    edge === "start" ? [0, part.end - SHORTEST] : [part.start + SHORTEST, files.get(part.path).seconds];
  const apply = (value) => {
    if (value === part[edge]) return;
    remember();
    parts[index] = { ...part, [edge]: value };
    selected = index;
    const from = startOf(index);
    seek(edge === "start" ? from : from + length(parts[index]) - 0.001);
  };
  handle.onpointerdown = (down) => {
    down.stopPropagation();
    handle.setPointerCapture(down.pointerId);
    stop();
    // The strip keeps its scale during the move, so the handle stays under the pointer.
    const scale = total() / $("strip").clientWidth;
    let value = part[edge];
    handle.onpointermove = (move) => {
      value = limit(part[edge] + (move.clientX - down.clientX) * scale, low, high);
      const moved = (value - part[edge]) / scale;
      handle.style.translate = `${moved}px`;
      const cut = handle.parentElement.querySelector(".cut");
      const inside = edge === "start" ? moved : -moved;
      Object.assign(cut.style, { [edge === "start" ? "left" : "right"]: "0", width: `${Math.max(inside, 0)}px` });
      load(part, edge === "start" ? value : value - 0.001);
      $("position").textContent = tenths(edge === "start" ? part.end - value : value - part.start);
    };
    handle.onpointerup = handle.onpointercancel = () => {
      handle.onpointermove = handle.onpointerup = handle.onpointercancel = null;
      apply(value);
      renderStrip();
    };
  };
  handle.onkeydown = (event) => {
    const step = { ArrowLeft: -0.1, ArrowRight: 0.1 }[event.key];
    if (!step) return;
    event.preventDefault();
    event.stopPropagation();
    stop();
    apply(limit(part[edge] + step, low, high));
    $("strip").querySelector(`.part.selected .trimmer.${edge}`)?.focus();
  };
  return handle;
}

function renderStrip() {
  const strip = $("strip");
  strip.querySelectorAll(".part").forEach((element) => element.remove());
  for (const [index, part] of parts.entries()) {
    const element = document.createElement("div");
    element.className = "part";
    element.style.left = percent(startOf(index));
    element.style.width = percent(length(part));
    const name = document.createElement("b");
    name.textContent = files.get(part.path).name;
    const time = document.createElement("span");
    time.textContent = tenths(length(part));
    const cut = document.createElement("i");
    cut.className = "cut";
    element.append(name, time, cut, trimmer(index, "start"), trimmer(index, "end"));
    element.title = files.get(part.path).name;
    strip.append(element);
  }
  if (parts.length) movePlayhead();
}

$("strip").onpointerdown = (down) => {
  if (!parts.length) return;
  const strip = $("strip");
  strip.setPointerCapture(down.pointerId);
  const move = ({ clientX }) => {
    const { left, width } = strip.getBoundingClientRect();
    seek(((clientX - left) / width) * total());
  };
  stop();
  move(down);
  strip.onpointermove = move;
  strip.onpointerup = strip.onpointercancel = () => (strip.onpointermove = null);
};

/* Changes */

function split() {
  const index = partAt(position);
  const part = parts[index];
  const at = part.start + position - startOf(index);
  if (at - part.start < SHORTEST || part.end - at < SHORTEST) return;
  remember();
  parts.splice(index, 1, { ...part, end: at }, { ...part, start: at });
  selected = index + 1;
  render();
}

function removePart() {
  if (!parts.length) return;
  remember();
  const at = startOf(selected);
  parts.splice(selected, 1);
  seek(at);
}

function movePart(by) {
  const target = selected + by;
  if (target < 0 || target >= parts.length) return;
  remember();
  [parts[selected], parts[target]] = [parts[target], parts[selected]];
  seek(startOf(target));
}

/** Adds a file at the end, or replaces everything with it. */
export async function openForEditing(path, { replace = false } = {}) {
  let file;
  try {
    file = await invoke("open_media", { path });
    if (!file) return;
    // Recordings that were cut off do not know their length.
    file.seconds ||= await measure(file.path);
  } catch (failure) {
    return hooks.problem(failure);
  }
  if (!replace && parts.length && files.get(parts[0].path).hasVideo !== file.hasVideo) {
    return hooks.problem({ code: "mixed" });
  }
  files.set(file.path, file);
  if (parts.length) remember();
  if (replace) parts = [];
  parts.push({ path: file.path, start: 0, end: file.seconds });
  stop();
  seek(startOf(parts.length - 1));
}

export function measure(path) {
  const probe = document.createElement("video");
  return new Promise((resolve, reject) => {
    probe.onloadedmetadata = () => {
      if (Number.isFinite(probe.duration)) return resolve(probe.duration);
      // Chromium finds the end by looking for a time far behind it.
      probe.ondurationchange = () => Number.isFinite(probe.duration) && resolve(probe.duration);
      probe.currentTime = 1e7;
    };
    probe.onerror = () => reject({ code: "media" });
    probe.src = window.__TAURI__.core.convertFileSrc(path);
  });
}

async function chooseFile() {
  const list = (await invoke("recordings")).filter(({ kind }) => kind !== "png");
  const buttons = list.map((file) => {
    const button = document.createElement("button");
    button.textContent = `${file.name}.${file.kind}`;
    button.onclick = () => {
      $("add-dialog").close();
      openForEditing(file.path);
    };
    return button;
  });
  $("add-list").replaceChildren(...buttons);
  $("add-list").hidden = !buttons.length;
  $("add-dialog").showModal();
}

async function save() {
  stop();
  exporting = true;
  $("progress").value = 0;
  render();
  try {
    const path = await invoke("export_media", { parts, size: $("size").value, codec: "h264", clean: !adjusts() && $("clean").checked, voices: adjusts() ? voices : null });
    hooks.saved(path);
  } catch (failure) {
    if (failure.code !== "cancelled") hooks.problem(failure);
  }
  exporting = false;
  render();
}

/* Page */

export function render() {
  const empty = !parts.length;
  const video = !empty && files.get(parts[0].path).hasVideo;
  $("edit-empty").hidden = !empty;
  $("bench").hidden = empty;
  $("add-file").hidden = empty;
  $("undo-edit").disabled = exporting || !past.length;
  if (empty) return;
  $("size-row").hidden = !video;
  renderVoices();
  $("bench").classList.toggle("sound-only", !video);
  $("play-edit").setAttribute("aria-label", t(playing ? "pause" : "playPart"));
  $("play-edit").title = t(playing ? "pause" : "playPart");
  $("play-edit").classList.toggle("playing", playing);
  for (const [id, key] of [["earlier", "earlier"], ["later", "later"], ["undo-edit", "undo"]]) {
    $(id).title = t(key);
    $(id).setAttribute("aria-label", t(key));
  }
  $("earlier").disabled = selected === 0;
  $("later").disabled = selected === parts.length - 1;
  $("bench").inert = exporting;
  $("add-file").disabled = exporting;
  $("making").hidden = !exporting;
  $("saving-options").hidden = exporting;
  renderStrip();
}

/** Connects the page; `problem` and `saved` show the results. */
export function setUpEditing(callbacks) {
  hooks = callbacks;
  $("play-edit").onclick = togglePlay;
  player.onclick = togglePlay;
  $("split").onclick = split;
  $("remove-part").onclick = removePart;
  $("earlier").onclick = () => movePart(-1);
  $("later").onclick = () => movePart(1);
  $("undo-edit").onclick = undoEdit;
  $("add-file").onclick = $("choose-file").onclick = chooseFile;
  $("add-close").onclick = () => $("add-dialog").close();
  $("add-other").onclick = () => {
    $("add-dialog").close();
    openForEditing(null);
  };
  $("save-edit").onclick = save;
  $("listen").onclick = listenToVoices;
  $("voices-on").onchange = () => {
    stop();
    render();
  };
  $("cancel-edit").onclick = () => invoke("cancel_export");
  listen("export", ({ payload }) => ($("progress").value = payload));
  let tabbing = false;
  addEventListener("pointerdown", () => (tabbing = false), true);
  addEventListener("keydown", (event) => {
    if (event.key === "Tab") tabbing = true;
    if ($("edit").hidden || exporting || !parts.length || $("add-dialog").open) return;
    // A button that was only clicked must not take the keys; one reached with Tab may.
    const typing = event.target.closest(tabbing ? "input, select, button" : "select");
    if (event.ctrlKey && event.code === "KeyZ") undoEdit();
    else if (event.ctrlKey || event.altKey || typing) return;
    else if (event.code === "Space") togglePlay();
    else if (event.code === "KeyS") split();
    else if (event.code === "Delete") removePart();
    else if (event.code === "ArrowLeft") seek(position - 0.1);
    else if (event.code === "ArrowRight") seek(position + 0.1);
    else return;
    event.preventDefault();
  });
}

export const stopPreview = () => {
  stop();
  render();
};
