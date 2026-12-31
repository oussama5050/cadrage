import { measure } from "./edit.js";
import { explain, fileSize, t } from "./i18n.js";

const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const $ = (id) => document.getElementById(id);

/** Time between two looks at whether a recording has ended. */
const RETRY_MS = 1000;
/** Largest difference in length between a complete copy and its original, in seconds. */
const TOLERANCE = 1;
/** What marks a smaller copy, in every language of the interface. */
const MARKS = ["(compressed)", "(compressée)"];

/** The videos to make smaller. */
let files = [];
/** Names of files that could not be opened, with the reason. */
let unreadable = [];
let size = "smaller";
let working = false;
let stopped = false;
/** Whether the work is over and the dialog shows how it went. */
let finished = false;
/** Path of each smaller copy, with the file it was made from. */
let copies = [];
/** Copies whose originals the user can still move to the Recycle Bin. */
let replaceable = [];
/** Whether the files are in the folder of the program, which is the only one it may delete from. */
let ours = false;
/** Largest expected size of each choice, once known. */
let estimates = {};
/** Whether the processor has to write AV1. */
let av1IsSlow = false;
/** Place of the current video in the list. */
let position = 0;
/** Finished part of the current video, from 0 to 1. */
let current = 0;
/** Seconds of video that are done. */
let secondsDone = 0;

const codec = () => $("compress-codec").value;
const whole = ({ path, seconds }) => ({ path, start: 0, end: seconds });
const total = (key) => files.reduce((sum, file) => sum + file[key], 0);

/** Whether the name says that the video was made smaller before. */
export const isCompressed = (name) => MARKS.some((mark) => name.replace(/ \(\d+\)$/, "").endsWith(mark));

function render() {
  for (const button of document.querySelectorAll("[data-size]")) {
    button.setAttribute("aria-pressed", String(button.dataset.size === size));
    const estimate = estimates[button.dataset.size];
    button.querySelector("output").textContent = estimate ? t("upTo", fileSize(estimate)) : "";
  }
  $("compress-options").inert = working || finished;
  $("compress-progress").hidden = !working;
  $("compress-go").hidden = working || finished;
  $("compress-open").hidden = !finished || copies.length !== 1;
  $("compress-recycle").hidden = !finished || !replaceable.length;
  $("compress-recycle").textContent = replaceable.length > 1 ? t("recycleSeveral", replaceable.length) : t("recycleOne");
  $("compress-close").textContent = t(!working ? "close" : files.length > 1 ? "stop" : "cancel");
}

function renderProgress(index) {
  const file = files[index];
  $("compress-progress").value = (secondsDone + current * file.seconds) / total("seconds");
  $("compress-note").textContent = files.length > 1 ? t("compressing", index + 1, files.length, file.name) : "";
}

function leaveOut(lines) {
  $("compress-left-out").hidden = !lines.length;
  $("compress-left-out").replaceChildren(
    ...lines.map((text) => Object.assign(document.createElement("li"), { textContent: text })),
  );
}

/** Says what the chosen format means for the user. */
function describe() {
  const hint = { h264: "compressSafe", h265: "compressSmall", av1: av1IsSlow ? "compressSlow" : "compressSmall" }[codec()];
  $("compress-note").textContent = `${t(hint)} ${t("compressKeeps")}`;
}

async function estimate() {
  estimates = {};
  render();
  const asked = codec();
  const askedFor = files;
  const of = async (choice) => {
    const sizes = await Promise.all(
      files.map((file) => invoke("estimate_size", { parts: [whole(file)], size: choice, codec: asked })),
    );
    return sizes.reduce((sum, bytes) => sum + bytes, 0);
  };
  const found = await Promise.all(["smaller", "smallest"].map(of)).catch(() => []);
  // Another format or other videos may have been chosen meanwhile.
  if (asked !== codec() || askedFor !== files) return;
  estimates = { smaller: found[0], smallest: found[1] };
  render();
}

/** Makes one copy. A recording goes first, so the work waits until it ends. */
async function compressOne(file) {
  for (;;) {
    try {
      return await invoke("compress_video", { part: whole(file), size, codec: codec(), mark: t("compressedMark") });
    } catch (failure) {
      if (failure.code !== "busy" || stopped) throw failure;
      $("compress-note").textContent = t("compressWaits");
      await new Promise((resolve) => setTimeout(resolve, RETRY_MS));
      if (stopped) throw { code: "cancelled" };
    }
  }
}

async function compress() {
  working = true;
  stopped = false;
  current = secondsDone = 0;
  copies = [];
  const problems = [...unreadable];
  let before = 0;
  let after = 0;
  leaveOut([]);
  render();
  for (const [index, file] of files.entries()) {
    if (stopped) break;
    current = 0;
    position = index;
    renderProgress(index);
    try {
      const { path, bytes } = await compressOne(file);
      if (path) {
        copies.push({ path, file });
        before += file.bytes;
        after += bytes;
      } else {
        problems.push(t("notSmaller", file.name));
      }
    } catch (failure) {
      if (failure.code === "cancelled") break;
      problems.push(t("notDone", file.name, explain(failure)));
      // The next ones would not fit either.
      if (failure.code === "full") break;
    }
    secondsDone += file.seconds;
  }
  working = false;
  replaceable = ours ? [...copies] : [];
  // Nothing happened yet, so the user can choose again.
  finished = !stopped || copies.length > 0;
  const result = !copies.length
    ? t("compressedNone")
    : files.length > 1
      ? t("compressedSeveral", copies.length, files.length + unreadable.length, fileSize(before), fileSize(after))
      : t("compressed", fileSize(before), fileSize(after));
  if (!finished) describe();
  else $("compress-note").textContent = stopped ? `${t("compressStopped")} ${result}` : result;
  leaveOut(finished ? problems : []);
  render();
}

/** Moves the originals away, but only those whose copy is complete. */
async function recycleOriginals() {
  $("compress-recycle").disabled = true;
  const problems = [];
  let moved = 0;
  for (const { path, file } of replaceable) {
    try {
      const copy = await open(path);
      if (Math.abs(copy.seconds - file.seconds) > TOLERANCE) throw { code: "failed", detail: t("badCopy") };
      await invoke("recycle_recording", { path: file.path });
      moved += 1;
    } catch (failure) {
      problems.push(t("notDone", file.name, failure.code === "failed" ? failure.detail : explain(failure)));
    }
  }
  replaceable = [];
  $("compress-recycle").disabled = false;
  if (moved) $("compress-note").textContent = t(moved > 1 ? "recycled" : "recycledOne");
  leaveOut(problems);
  render();
}

/** Lets the engine read a file; `null` if the user picked none. */
async function open(path) {
  const file = await invoke("open_media", { path });
  if (!file) return null;
  if (!file.hasVideo) throw { code: "notVideo" };
  // Recordings that were cut off do not know their length.
  file.seconds ||= await measure(file.path);
  return file;
}

/** Opens the dialog for recordings, or for a file the user picks. */
export async function openCompressor(paths, { codecs, convertCodecs }) {
  const opened = [];
  unreadable = [];
  for (const path of paths ?? [null]) {
    try {
      const file = await open(path);
      if (!file) return;
      opened.push(file);
    } catch (failure) {
      if (!paths || paths.length === 1) throw failure;
      unreadable.push(t("notDone", path.split("\\").pop(), explain(failure)));
    }
  }
  if (!opened.length) throw { code: "media" };
  files = opened;
  ours = Boolean(paths);
  copies = replaceable = [];
  finished = false;
  $("compress-codec").replaceChildren(
    ...["h264", "h265", "av1"].map((name) => {
      const option = new Option(t(convertCodecs.includes(name) ? name : "codecMissing", t(name)), name);
      option.disabled = !convertCodecs.includes(name);
      return option;
    }),
  );
  $("compress-codec").value = "h264";
  $("compress-title").textContent = t(files.length > 1 ? "compressSeveral" : "compressFile");
  $("compress-name").textContent =
    files.length > 1 ? t("severalVideos", files.length, fileSize(total("bytes"))) : `${files[0].name} (${fileSize(files[0].bytes)})`;
  av1IsSlow = !codecs.includes("av1");
  describe();
  leaveOut(unreadable);
  $("compress-dialog").showModal();
  estimate();
}

/** Connects the dialog; `done` runs after it closes with new files. */
export function setUpCompressor({ done, open: play }) {
  for (const button of document.querySelectorAll("[data-size]")) {
    button.onclick = () => {
      size = button.dataset.size;
      render();
    };
  }
  $("compress-codec").onchange = () => {
    describe();
    estimate();
  };
  $("compress-go").onclick = compress;
  $("compress-open").onclick = () => play(copies[0].path);
  $("compress-recycle").onclick = recycleOriginals;
  const leave = () => {
    if (!working) return $("compress-dialog").close();
    stopped = true;
    invoke("cancel_export");
  };
  $("compress-close").onclick = leave;
  $("compress-dialog").oncancel = (event) => {
    event.preventDefault();
    leave();
  };
  $("compress-dialog").onclose = () => finished && done();
  listen("export", ({ payload }) => {
    if (!working) return;
    // The user stopped before this file had begun.
    if (stopped) return void invoke("cancel_export");
    current = payload;
    renderProgress(position);
  });
}
