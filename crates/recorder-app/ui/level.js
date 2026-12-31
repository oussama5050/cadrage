/** Quietest sound that moves the line, in decibels. */
const SILENCE = -60;
/** Part of the line it falls back in a second, so short pauses do not make it flicker. */
const FALL = 1.1;

/**
 * Moves the lines of one input.
 *
 * Sound is heard in proportion to its logarithm. The line follows louder sound at once and
 * falls back slowly.
 */
export function follow(lines) {
  let level = 0;
  let at = performance.now();
  return (peak) => {
    const now = performance.now();
    const loud = peak > 0 ? Math.min(Math.max(1 - (20 * Math.log10(peak)) / SILENCE, 0), 1) : 0;
    level = Math.max(loud, level - (FALL * (now - at)) / 1000, 0);
    at = now;
    for (const line of lines) line.style.setProperty("--level", `${(level * 100).toFixed(1)}%`);
  };
}
