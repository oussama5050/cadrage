import { PAINT, paintShape } from "./shapes.js";

const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

/** Thickness of lines in logical pixels; readable in a video that is shown smaller. */
const THICKNESS = 5;
const canvas = document.getElementById("canvas");
const context = canvas.getContext("2d");

let shapes = [];
let draft = null;
let style = { tool: "pen", colour: "#d92f33" };

function draw() {
  context.clearRect(0, 0, canvas.width, canvas.height);
  for (const shape of draft ? [...shapes, draft] : shapes) paintShape(context, shape, PAINT);
}

function fit() {
  canvas.width = Math.round(innerWidth * devicePixelRatio);
  canvas.height = Math.round(innerHeight * devicePixelRatio);
  draw();
}

const position = ({ clientX, clientY }) => ({ x: clientX * devicePixelRatio, y: clientY * devicePixelRatio });

function undo() {
  shapes = shapes.slice(0, -1);
  draw();
}

function clear() {
  shapes = [];
  draft = null;
  draw();
}

canvas.addEventListener("pointerdown", (event) => {
  if (event.button !== 0) return;
  const from = position(event);
  draft = { ...style, size: THICKNESS * devicePixelRatio, from, to: from, points: [from] };
  canvas.setPointerCapture(event.pointerId);
});
canvas.addEventListener("pointermove", (event) => {
  if (!draft) return;
  draft.to = position(event);
  // Fast strokes stay round, because the mouse reports more often than the screen updates.
  if (draft.tool === "pen") draft.points.push(...event.getCoalescedEvents().map(position), draft.to);
  draw();
});
canvas.addEventListener("pointerup", () => {
  if (!draft) return;
  const { tool, from, to } = draft;
  const length = Math.hypot(to.x - from.x, to.y - from.y);
  if (tool === "pen" || length > THICKNESS * 2) shapes = [...shapes, draft];
  draft = null;
  draw();
});
canvas.addEventListener("pointercancel", () => {
  draft = null;
  draw();
});
addEventListener("contextmenu", (event) => event.preventDefault());
addEventListener("keydown", (event) => {
  if (event.key === "Escape") invoke("set_drawing", { on: false });
  if (event.key === "Delete") clear();
  if (event.ctrlKey && event.code === "KeyZ") undo();
});
addEventListener("resize", fit);
fit();

listen("board-style", ({ payload }) => (style = payload));
listen("board-undo", undo);
listen("board-clear", clear);
listen("overlays", ({ payload }) => {
  if (!payload.drawing && !shapes.length) invoke("hide_board");
});
