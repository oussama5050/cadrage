import { setLanguage, t } from "./i18n.js";
import { setTheme } from "./theme.js";

const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const $ = (id) => document.getElementById(id);
const clamp = (value, low, high) => Math.min(Math.max(value, low), Math.max(low, high));

/** Edges that each handle moves: -1 is left or top, 1 is right or bottom. */
const HANDLES = [[-1, -1], [0, -1], [1, -1], [-1, 0], [1, 0], [-1, 1], [0, 1], [1, 1]];

let request = null;
/** Selected area in physical pixels, or null. */
let area = null;
let ratio = 0;

for (const [h, v] of HANDLES) {
  const handle = document.createElement("i");
  handle.dataset.h = h;
  handle.dataset.v = v;
  handle.style.left = `${(h + 1) * 50}%`;
  handle.style.top = `${(v + 1) * 50}%`;
  handle.style.cursor = h && v ? (h === v ? "nwse-resize" : "nesw-resize") : h ? "ew-resize" : "ns-resize";
  $("area").append(handle);
}

/** Area between a fixed corner and the pointer, in the chosen shape and inside the screen. */
function span(anchor, point) {
  const right = point.x >= anchor.x;
  const down = point.y >= anchor.y;
  const roomX = right ? request.width - anchor.x : anchor.x;
  const roomY = down ? request.height - anchor.y : anchor.y;
  let width = clamp(Math.abs(point.x - anchor.x), 0, roomX);
  let height = clamp(Math.abs(point.y - anchor.y), 0, roomY);
  if (ratio) {
    width = Math.min(Math.max(width, height * ratio), roomX, roomY * ratio);
    height = width / ratio;
  }
  return { x: right ? anchor.x : anchor.x - width, y: down ? anchor.y : anchor.y - height, width, height };
}

/** Videos need even sides. */
const even = (value) => Math.round(value / 2) * 2;

/** Enlarges small areas and keeps everything on the screen. */
function settle({ x, y, width, height }) {
  const grow = Math.max(1, ratio ? request.minSide / Math.min(width, height) : 1);
  width = clamp(even(width * grow), request.minSide, request.width);
  height = clamp(even(height * grow), request.minSide, request.height);
  return {
    x: clamp(Math.round(x), 0, request.width - width),
    y: clamp(Math.round(y), 0, request.height - height),
    width,
    height,
  };
}

/** Refits the current area to the chosen shape around its centre. */
function reshape() {
  if (!area || !ratio) return;
  const scale = Math.min(1, request.width / (area.height * ratio));
  let height = Math.min(area.height, area.width / ratio) * scale;
  let width = height * ratio;
  area = settle({ x: area.x + (area.width - width) / 2, y: area.y + (area.height - height) / 2, width, height });
}

function draw() {
  const unit = devicePixelRatio;
  $("area").hidden = $("size").hidden = $("use").hidden = !area;
  $("copy").hidden = !area || request.purpose !== "screenshot";
  $("drag").hidden = Boolean(area);
  for (const button of $("shapes").children) {
    button.setAttribute("aria-pressed", String(Number(button.dataset.ratio) === ratio));
  }
  const panel = $("panel");
  if (!area) {
    $("shade").style.clipPath = "none";
    panel.style.left = `${(innerWidth - panel.offsetWidth) / 2}px`;
    panel.style.top = "48px";
    return;
  }
  const [x, y, w, h] = [area.x, area.y, area.width, area.height].map((value) => value / unit);
  Object.assign($("area").style, { left: `${x}px`, top: `${y}px`, width: `${w}px`, height: `${h}px` });
  // An even-odd path cuts the selected area out of the shade.
  $("shade").style.clipPath =
    `path(evenodd, "M0 0H${innerWidth}V${innerHeight}H0Z M${x} ${y}h${w}v${h}h${-w}Z")`;
  $("size").textContent = `${area.width} × ${area.height}`;
  const below = y + h + 16;
  const fits = [below, y - panel.offsetHeight - 16].find((top) => top >= 8 && top + panel.offsetHeight <= innerHeight - 8);
  panel.style.top = `${fits ?? y + h - panel.offsetHeight - 16}px`;
  panel.style.left = `${clamp(x + (w - panel.offsetWidth) / 2, 8, innerWidth - panel.offsetWidth - 8)}px`;
}

function resize(start, [h, v], point) {
  const x = h < 0 ? start.x + start.width : start.x;
  const y = v < 0 ? start.y + start.height : start.y;
  if (h && v) return span({ x, y }, point);
  if (h) {
    const next = span({ x, y: start.y }, { x: point.x, y: start.y + (ratio ? 0 : start.height) });
    return ratio ? next : { ...next, y: start.y, height: start.height };
  }
  const next = span({ x: start.x, y }, { x: start.x + (ratio ? 0 : start.width), y: point.y });
  return ratio ? next : { ...next, x: start.x, width: start.width };
}

addEventListener("pointerdown", (event) => {
  if (!request || event.button !== 0 || $("panel").contains(event.target)) return;
  const at = ({ clientX, clientY }) => ({ x: clientX * devicePixelRatio, y: clientY * devicePixelRatio });
  const from = at(event);
  const start = area;
  const handle = event.target.dataset.h && [Number(event.target.dataset.h), Number(event.target.dataset.v)];
  const inside = event.target === $("area");
  let moved = false;
  document.body.setPointerCapture(event.pointerId);
  const move = (next) => {
    const point = at(next);
    moved ||= Math.hypot(point.x - from.x, point.y - from.y) > 4;
    if (!moved) return;
    if (handle) area = resize(start, handle, point);
    else if (inside) area = settle({ ...start, x: start.x + point.x - from.x, y: start.y + point.y - from.y });
    else area = span(from, point);
    area = Object.fromEntries(Object.entries(area).map(([key, value]) => [key, Math.round(value)]));
    draw();
  };
  const end = () => {
    removeEventListener("pointermove", move);
    if (moved) area = settle(area);
    draw();
  };
  addEventListener("pointermove", move);
  addEventListener("pointerup", end, { once: true });
});

function finish(region, outcome = "use") {
  invoke("finish_picker", { region, outcome });
  request = null;
}
const use = () => area && request && finish({ monitor: request.monitor, ...area });
const copy = () => area && request?.purpose === "screenshot" && finish({ monitor: request.monitor, ...area }, "copy");
const cancel = () => request && finish(area && { monitor: request.monitor, ...area }, "cancel");

addEventListener("keydown", ({ key, code, ctrlKey }) => {
  if (ctrlKey && code === "KeyC") copy();
  if (key === "Escape") cancel();
  if (key === "Enter") use();
});
addEventListener("dblclick", ({ target }) => target === $("area") && use());
$("use").onclick = use;
$("copy").onclick = copy;
$("cancel").onclick = cancel;
for (const button of $("shapes").children) {
  button.onclick = () => {
    ratio = Number(button.dataset.ratio);
    reshape();
    draw();
  };
}
addEventListener("resize", () => request && draw());

async function open(next) {
  if (!next) return;
  request = next;
  $("told").hidden = true;
  $("shade").hidden = $("panel").hidden = false;
  ratio = 0;
  const saved = next.region;
  area = saved && settle({ x: saved.x, y: saved.y, width: saved.width, height: saved.height });
  const { language, theme } = await invoke("preferences");
  setLanguage(language);
  setTheme(theme);
  $("use").textContent = t({ record: "use", screenshot: "capture", scroll: "captureLong" }[next.purpose]);
  $("drag").textContent = t(next.purpose === "scroll" ? "dragScroll" : "drag");
  draw();
}

await listen("picker", ({ payload }) => open(payload));
await listen("message", ({ payload }) => {
  $("shade").hidden = $("panel").hidden = $("area").hidden = true;
  const told = $("told");
  told.textContent = t(payload);
  told.hidden = false;
  // In the middle of what was drawn, but always inside the screen.
  const middle = (start, length, room, own) => clamp((start + length / 2) / devicePixelRatio - own / 2, 8, room - own - 8);
  told.style.left = `${middle(area.x, area.width, innerWidth, told.offsetWidth)}px`;
  told.style.top = `${middle(area.y, area.height, innerHeight, told.offsetHeight)}px`;
});
setLanguage((await invoke("preferences")).language);
