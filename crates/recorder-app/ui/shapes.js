/** Ways to draw on a canvas; each takes a shape in canvas pixels. */

export const box = ({ from, to }) => ({
  x: Math.min(from.x, to.x), y: Math.min(from.y, to.y),
  width: Math.abs(to.x - from.x), height: Math.abs(to.y - from.y),
});

export const PAINT = {
  pen(context, { points }) {
    context.beginPath();
    for (const { x, y } of points) context.lineTo(x, y);
    context.stroke();
  },
  box(context, shape) {
    const { x, y, width, height } = box(shape);
    context.strokeRect(x, y, width, height);
  },
  arrow(context, { from, to, size }) {
    const angle = Math.atan2(to.y - from.y, to.x - from.x);
    const length = Math.hypot(to.x - from.x, to.y - from.y);
    const head = Math.min(size * 5, length);
    const at = (distance, side) => [
      to.x - distance * Math.cos(angle) + side * Math.sin(angle),
      to.y - distance * Math.sin(angle) - side * Math.cos(angle),
    ];
    context.beginPath();
    context.moveTo(from.x, from.y);
    context.lineTo(...at(head * 0.8, 0));
    context.stroke();
    context.beginPath();
    context.moveTo(to.x, to.y);
    context.lineTo(...at(head, head * 0.5));
    context.lineTo(...at(head, -head * 0.5));
    context.fill();
  },
};

/** Draws `shape` with `paint`, in its own colour and thickness. */
export function paintShape(context, shape, paint) {
  context.save();
  context.strokeStyle = context.fillStyle = shape.colour;
  context.lineWidth = shape.size;
  context.lineCap = context.lineJoin = "round";
  paint[shape.tool](context, shape);
  context.restore();
}
