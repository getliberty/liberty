import { readFileSync } from "node:fs";

const css = readFileSync("../../docs/brand/brand.css", "utf8");

// Email clients need literal colors. Resolve the kit's semantic aliases at build time.
function color(token: string, dark: boolean) {
  function resolve(key: string): string {
    const raw = css.match(new RegExp(`--liberty-${key}:\\s*([^;]+);`))?.[1];
    if (!raw) throw new Error(`Missing brand token --liberty-${key}`);
    const value = raw.match(/^light-dark\((.+), (.+)\)$/)?.[dark ? 2 : 1] ?? raw;
    const alias = value.match(/^var\(--liberty-([a-z-]+)\)$/)?.[1];
    if (alias) return resolve(alias);
    if (!/^#[a-f\d]{6}$/i.test(value)) throw new Error(`Unsupported email color ${value}`);
    return value;
  }
  return resolve(token);
}

function palette(dark: boolean) {
  const pick = (token: string) => color(token, dark);
  return {
    background: pick(dark ? "page" : "surface"),
    card: pick(dark ? "surface" : "page"),
    text: pick("text"),
    secondary: pick("muted"),
    border: pick("line"),
    action: pick("action"),
    onAction: pick("on-action"),
    selected: pick("selected"),
  };
}

export const light = palette(false);
const dark = palette(true);

export const styles = `
@media (max-width: 480px) {
  .content { padding: 24px 20px !important; }
  .outer { padding: 16px 10px !important; }
}
@media (prefers-color-scheme: dark) {
  .canvas { background-color: ${dark.background} !important; }
  .content { background-color: ${dark.card} !important; color: ${dark.text} !important; }
  .content, .rule { border-color: ${dark.border} !important; }
  .secondary { color: ${dark.secondary} !important; }
  .key { background-color: ${dark.selected} !important; color: ${dark.action} !important; }
  .cta { background-color: ${dark.action} !important; color: ${dark.onAction} !important; }
}`;
