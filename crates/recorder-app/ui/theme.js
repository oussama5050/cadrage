/** Applies a theme, whose colours are in base.css and whose layout is in compact.css. */
export function setTheme(name) {
  document.documentElement.dataset.theme = name;
}
