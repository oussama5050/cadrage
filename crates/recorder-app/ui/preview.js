import { language } from "./i18n.js";

/** Shows clicks and shortcuts as `input_display.rs` draws them; keep both in step. */
const CLICK_TIME = 550;
const KEY_TIME = 1400;
const FADE = 0.3;
/** Font size of the caption; every mark follows from it. */
const SIZE = 24;
const COLOURS = { left: "244 190 44", right: "46 140 230", shade: "18 64 63", charcoal: "22 22 24" };
/** The page below, in the colours of the interface. */
const PAGES = {
  classic: { ground: "#f8fbfa", text: "#dbe5e3", picture: "#a9bcba" },
  compact: { ground: "#2a2a2e", text: "#3d3d43", picture: "#55555c" },
};
/** Time between two steps of the demonstration. */
const STEP = 1700;
/** Where the pointer goes, as parts of the width and height. */
const STOPS = [
  { x: 0.3, y: 0.36, button: "left" },
  { x: 0.68, y: 0.28, button: "left" },
  { x: 0.52, y: 0.5, button: "right" },
];

const calm = matchMedia("(prefers-reduced-motion: reduce)");
let canvas;
let options = { clicks: null, keys: false };
let clicks = [];
let caption = null;
let running = false;
let beganAt = 0;
let step = -1;
/** Until when the user is trying it, so the demonstration waits. */
let handsOn = 0;

const isDark = () => document.documentElement.dataset.theme === "compact";
const shade = () => (isDark() ? "charcoal" : "shade");
const paint = (colour, alpha) => `rgb(${COLOURS[colour]} / ${alpha})`;
const smooth = (value) => value * value * (3 - 2 * value);

function markLines(style, progress) {
  if (style === "focus") {
    const left = 1 - Math.min(progress / 0.4, 1);
    const side = 0.8 + 0.8 * left * left;
    const arm = 0.45;
    return [[-1, -1], [1, -1], [1, 1], [-1, 1]].flatMap(([h, v]) => [
      [h * side, v * side, h * (side - arm), v * side],
      [h * side, v * side, h * side, v * (side - arm)],
    ]);
  }
  return Array.from({ length: 8 }, (_, number) => {
    const [cos, sin] = [Math.cos((number * Math.PI) / 4), Math.sin((number * Math.PI) / 4)];
    const near = 0.55 + 0.9 * progress;
    const far = near + 0.6 * (1 - progress);
    return [cos * near, sin * near, cos * far, sin * far];
  });
}

/** Draws one moment of a click, with `progress` from 0 to 1. */
export function drawMark(context, style, { x, y, button = "left", progress, size = SIZE }) {
  const alpha = style === "focus" ? Math.min((1 - progress) / 0.4, 1) : 1 - progress;
  context.save();
  context.translate(x, y);
  context.beginPath();
  if (style === "ring") context.arc(0, 0, size * (0.5 + 0.8 * progress), 0, 2 * Math.PI);
  else {
    for (const [fromX, fromY, toX, toY] of markLines(style, progress)) {
      context.moveTo(fromX * size, fromY * size);
      context.lineTo(toX * size, toY * size);
    }
  }
  for (const [colour, strength, width] of [[shade(), 0.55, 0.26], [button, 1, 0.15]]) {
    context.strokeStyle = paint(colour, strength * alpha);
    context.lineWidth = width * size;
    context.stroke();
  }
  context.restore();
}

function drawCaption(context, width, height) {
  const left = 1 - Math.min((performance.now() - caption.at) / KEY_TIME, 1);
  const alpha = Math.min(left / FADE, 1);
  context.font = `600 ${SIZE}px Bahnschrift`;
  context.textBaseline = "middle";
  const text = context.measureText(caption.text).width;
  const line = SIZE * 1.2;
  const top = height - line - SIZE * 1.4;
  context.fillStyle = paint(shade(), 0.94 * alpha);
  context.beginPath();
  context.roundRect((width - text) / 2 - SIZE * 0.8, top - SIZE * 0.4, text + SIZE * 1.6, line + SIZE * 0.8, SIZE * 0.35);
  context.fill();
  context.fillStyle = `rgb(247 250 250 / ${alpha})`;
  context.fillText(caption.text, (width - text) / 2, top + line / 2);
}

/** A plain page for the pointer to click on. */
function drawPage(context, width, height) {
  const page = PAGES[isDark() ? "compact" : "classic"];
  context.fillStyle = page.ground;
  context.fillRect(0, 0, width, height);
  context.fillStyle = page.text;
  for (const [x, y, w, h] of [[0.06, 0.12, 0.34, 0.09], [0.06, 0.3, 0.42, 0.045], [0.06, 0.39, 0.37, 0.045], [0.06, 0.48, 0.4, 0.045]]) {
    context.fillRect(x * width, y * height, w * width, h * height);
  }
  context.fillStyle = page.picture;
  context.fillRect(0.6 * width, 0.14 * height, 0.32 * width, 0.42 * height);
}

function drawPointer(context, { x, y }) {
  context.save();
  context.translate(x, y);
  context.scale(1.25, 1.25);
  context.beginPath();
  for (const [toX, toY] of [[0, 0], [0, 16.500], [3.900, 12.900], [6.300, 18.600], [8.700, 17.600], [6.300, 12], [11.600, 12]]) context.lineTo(toX, toY);
  context.closePath();
  context.fillStyle = "#fff";
  context.strokeStyle = "#111d1d";
  context.lineWidth = 1.2;
  context.fill();
  context.stroke();
  context.restore();
}

const click = (x, y, button) => clicks.push({ x, y, button, at: performance.now() });
const press = (text) => (caption = { text, at: performance.now() });

function draw() {
  if (!running) return;
  const now = performance.now();
  const { clientWidth: width, clientHeight: height } = canvas;
  const [wide, high] = [width, height].map((side) => Math.round(side * devicePixelRatio));
  if (canvas.width !== wide || canvas.height !== high) Object.assign(canvas, { width: wide, height: high });
  const context = canvas.getContext("2d");
  context.setTransform(devicePixelRatio, 0, 0, devicePixelRatio, 0, 0);
  drawPage(context, width, height);

  const automatic = now > handsOn && !calm.matches;
  const current = Math.floor((now - beganAt) / STEP);
  const [from, to] = [STOPS[current % STOPS.length], STOPS[(current + 1) % STOPS.length]];
  const moved = smooth(Math.min(((now - beganAt) % STEP) / 700, 1));
  const pointer = { x: (from.x + (to.x - from.x) * moved) * width, y: (from.y + (to.y - from.y) * moved) * height };
  // Each stop clicks once, when the pointer has arrived.
  if (automatic && moved === 1 && step !== current) {
    step = current;
    click(pointer.x, pointer.y, to.button);
    if (current % 2 === 0) press(language === "fr" ? "Ctrl + Maj + S" : "Ctrl + Shift + S");
  }
  clicks = clicks.filter(({ at }) => now - at < CLICK_TIME);
  if (options.clicks) {
    for (const { at, ...mark } of clicks) drawMark(context, options.clicks, { ...mark, progress: (now - at) / CLICK_TIME });
  }
  if (caption && now - caption.at >= KEY_TIME) caption = null;
  if (options.keys && caption) drawCaption(context, width, height);
  if (automatic) drawPointer(context, pointer);
  requestAnimationFrame(draw);
}

/** Plays while `shown`; `clicks` is a style or null, and `keys` shows shortcuts. */
export function showPreview(shown, next) {
  options = next;
  if (shown === running) return;
  running = shown;
  if (!running) return;
  beganAt = performance.now();
  step = -1;
  clicks = [];
  caption = null;
  requestAnimationFrame(draw);
}

export function setUpPreview(element) {
  canvas = element;
  canvas.oncontextmenu = (event) => event.preventDefault();
  canvas.onpointermove = () => (handsOn = performance.now() + 2500);
  canvas.onpointerdown = (event) => {
    handsOn = performance.now() + 2500;
    if (event.button !== 1) click(event.offsetX, event.offsetY, event.button === 2 ? "right" : "left");
  };
  // Letters alone stay private in recordings, so they do nothing here either.
  addEventListener("keydown", ({ code, ctrlKey, altKey, shiftKey }) => {
    const key = code.match(/^(?:Key|Digit)(.)$/)?.[1];
    if (!running || !key || !(ctrlKey || altKey)) return;
    const shift = language === "fr" ? "Maj" : "Shift";
    press([ctrlKey && "Ctrl", altKey && "Alt", shiftKey && shift, key].filter(Boolean).join(" + "));
  });
}
