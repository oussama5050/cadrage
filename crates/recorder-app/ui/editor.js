import { t } from "./i18n.js";
import { box, PAINT as SHAPES, paintShape } from "./shapes.js";

const $ = (id) => document.getElementById(id);
const COLOURS = ["#d92f33", "#f4be2c", "#1f7ae0", "#1c9a5b", "#101818", "#ffffff"];

/** The picture and everything drawn on it, in picture pixels. */
let picture = null;
let shapes = [];
let crop = null;
/** Earlier states, for undo. */
let history = [];
let draft = null;
/** Called with everything drawn, after each change. */
let changed = () => {};
let style = { tool: "arrow", colour: COLOURS[0], weight: 4 };
const canvas = $("canvas");
const context = canvas.getContext("2d");

/** Picture pixels per screen pixel, so strokes look the same at any zoom. */
const zoom = () => canvas.width / canvas.getBoundingClientRect().width;

/** Averages part of the canvas into `columns` by `rows` pixels. */
function shrink(source, columns, rows) {
  // Halving again and again averages every pixel; one big step would skip most of them.
  let factor = 2 ** Math.ceil(Math.log2(Math.max(source[2] / columns, source[3] / rows, 1)));
  let image = canvas;
  let from = source;
  for (; factor >= 1; factor /= 2) {
    const next = new OffscreenCanvas(columns * factor, rows * factor);
    next.getContext("2d").drawImage(image, ...from, 0, 0, next.width, next.height);
    image = next;
    from = [0, 0, next.width, next.height];
  }
  return image;
}

const PAINT = {
  ...SHAPES,
  text(_, { from, text, size }) {
    context.font = `600 ${size * 7}px Bahnschrift, sans-serif`;
    context.textBaseline = "top";
    text.split("\n").forEach((line, index) => context.fillText(line, from.x, from.y + index * size * 8.4));
  },
  hide(_, shape) {
    const area = box(shape);
    if (area.width < 1 || area.height < 1) return;
    // Few, large blocks: small ones can be turned back into readable text.
    const block = Math.max(16, Math.min(area.width, area.height) / 4);
    const view = crop ?? { x: 0, y: 0 };
    const source = [area.x - view.x, area.y - view.y, area.width, area.height];
    const small = shrink(source, Math.ceil(area.width / block), Math.ceil(area.height / block));
    context.imageSmoothingEnabled = false;
    context.drawImage(small, area.x, area.y, area.width, area.height);
  },
  crop(_, shape) {
    const { x, y, width, height } = box(shape);
    context.fillStyle = "rgb(10 34 34 / 0.55)";
    context.beginPath();
    context.rect(0, 0, picture.width, picture.height);
    context.rect(x, y, width, height);
    context.fill("evenodd");
    context.strokeStyle = "#f4be2c";
    context.lineWidth = 2 * zoom();
    context.strokeRect(x, y, width, height);
  },
};

function draw() {
  if (!picture) return;
  const view = crop ?? { x: 0, y: 0, width: picture.width, height: picture.height };
  if (canvas.width !== view.width || canvas.height !== view.height) {
    canvas.width = view.width;
    canvas.height = view.height;
    // A long page would shrink to a thread, so it keeps its width and scrolls instead.
    $("easel").classList.toggle("tall", view.height > view.width * 2);
  }
  context.setTransform(1, 0, 0, 1, -view.x, -view.y);
  context.drawImage(picture, 0, 0);
  for (const shape of draft ? [...shapes, draft] : shapes) {
    paintShape(context, shape, PAINT);
  }
  $("undo").disabled = history.length === 0;
}

/** Remembers the current state before `change` alters it. */
function edit(change) {
  history.push({ shapes, crop });
  change();
  draw();
  changed(edits());
}

function undo() {
  const previous = history.pop();
  if (!previous) return;
  ({ shapes, crop } = previous);
  draw();
  changed(edits());
}

function position({ clientX, clientY }) {
  const frame = canvas.getBoundingClientRect();
  const limit = (value, high) => Math.min(Math.max(value, 0), high);
  return {
    x: limit((clientX - frame.left) * zoom(), canvas.width) + (crop?.x ?? 0),
    y: limit((clientY - frame.top) * zoom(), canvas.height) + (crop?.y ?? 0),
  };
}

function write(event) {
  const from = position(event);
  const size = style.weight * zoom();
  const field = document.createElement("textarea");
  const stage = $("easel").getBoundingClientRect();
  field.className = "typing";
  field.rows = 1;
  field.setAttribute("aria-label", t("text"));
  Object.assign(field.style, {
    left: `${event.clientX - stage.left}px`, top: `${event.clientY - stage.top + $("easel").scrollTop}px`,
    color: style.colour, fontSize: `${style.weight * 7}px`,
  });
  const { colour } = style;
  let done = false;
  const finish = (keep) => {
    if (done) return;
    done = true;
    field.remove();
    const text = field.value.trimEnd();
    if (keep && text) edit(() => (shapes = [...shapes, { tool: "text", from, text, size, colour }]));
  };
  field.onblur = () => finish(true);
  field.oninput = () => (field.rows = field.value.split("\n").length);
  field.onkeydown = (key) => {
    key.stopPropagation();
    if (key.key === "Escape") finish(false);
    if (key.key === "Enter" && !key.shiftKey) {
      key.preventDefault();
      finish(true);
    }
  };
  $("easel").append(field);
  field.focus();
}

canvas.addEventListener("pointerdown", (event) => {
  if (event.button !== 0) return;
  event.preventDefault();
  if (document.activeElement?.className === "typing") return document.activeElement.blur();
  if (style.tool === "text") return write(event);
  const from = position(event);
  draft = { tool: style.tool, colour: style.colour, size: style.weight * zoom(), from, to: from, points: [from] };
  canvas.setPointerCapture(event.pointerId);
});
canvas.addEventListener("pointermove", (event) => {
  if (!draft) return;
  draft.to = position(event);
  if (draft.tool === "pen") draft.points.push(draft.to);
  draw();
});
canvas.addEventListener("pointerup", () => {
  if (!draft) return;
  const shape = draft;
  draft = null;
  const area = box(shape);
  const tiny = Math.max(area.width, area.height) < 4 * zoom() && shape.tool !== "pen";
  if (tiny) return draw();
  if (shape.tool !== "crop") return edit(() => (shapes = [...shapes, shape]));
  const x = Math.round(area.x);
  const y = Math.round(area.y);
  const width = Math.round(area.width);
  const height = Math.round(area.height);
  if (width < 8 || height < 8) return draw();
  edit(() => (crop = { x, y, width, height }));
});
canvas.addEventListener("pointercancel", () => {
  draft = null;
  draw();
});

function renderStyle() {
  for (const button of document.querySelectorAll("[data-tool]")) {
    button.setAttribute("aria-pressed", String(button.dataset.tool === style.tool));
  }
  for (const button of document.querySelectorAll("[data-colour]")) {
    button.setAttribute("aria-pressed", String(button.dataset.colour === style.colour));
  }
  $("weight").value = style.weight;
  canvas.style.cursor = style.tool === "text" ? "text" : "crosshair";
}

for (const colour of COLOURS) {
  const button = document.createElement("button");
  button.dataset.colour = colour;
  button.style.setProperty("--ink", colour);
  $("colours").append(button);
}
for (const button of document.querySelectorAll("[data-tool], [data-colour]")) {
  button.onclick = () => {
    Object.assign(style, button.dataset.tool ? { tool: button.dataset.tool } : { colour: button.dataset.colour });
    renderStyle();
  };
}
$("weight").onchange = ({ target }) => (style.weight = Number(target.value));
$("undo").onclick = undo;
renderStyle();

/** Translates the names of the tools. */
export function labelTools() {
  for (const button of document.querySelectorAll("[data-tool]")) {
    button.title = t(button.dataset.tool);
    button.setAttribute("aria-label", button.title);
  }
  COLOURS.forEach((colour, index) => {
    const button = document.querySelector(`[data-colour="${colour}"]`);
    button.title = t("colours").split(",")[index];
    button.setAttribute("aria-label", button.title);
  });
  $("undo").title = t("undo");
  $("undo").setAttribute("aria-label", t("undo"));
  $("discard").title = t("discard");
  $("discard").setAttribute("aria-label", t("discard"));
  $("read").title = t("readText");
  $("read").setAttribute("aria-label", t("readText"));
  $("weight").setAttribute("aria-label", t("weight"));
}

const edits = () => ({ shapes, crop });

export const onChange = (callback) => (changed = callback);

/** Opens a picture, with what was drawn on it earlier if anything. */
export async function openPicture(png, earlier = {}) {
  picture = await createImageBitmap(new Blob([png], { type: "image/png" }));
  shapes = earlier.shapes ?? [];
  crop = earlier.crop ?? null;
  draft = null;
  // Each shape can be undone again, then the crop.
  history = shapes.map((_, index) => ({ shapes: shapes.slice(0, index), crop }));
  if (crop) history.unshift({ shapes: [], crop: null });
  $("easel").scrollTop = 0;
  draw();
}

/** Closes the picture; returns a function that brings it back. */
export function closePicture() {
  const before = { picture, shapes, crop, history };
  picture = null;
  return () => {
    ({ picture, shapes, crop, history } = before);
    draw();
    changed(edits());
  };
}

export const hasPicture = () => picture !== null;
export { undo };

/** The edited picture as a PNG file. */
export const exportPicture = () => new Promise((resolve) => canvas.toBlob(resolve, "image/png"));
