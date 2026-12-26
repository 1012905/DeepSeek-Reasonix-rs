import { expect, it } from "vitest";

const SHEETS = import.meta.glob("./*.css", { query: "?raw", import: "default", eager: true }) as Record<string, string>;
const SHEET_TEXTS = Object.entries(SHEETS).map(([file, text]) => [file.slice(2), text] as [string, string]);
const sheet = (...names: string[]) => names.map((n) => { const text = SHEETS[`./${n}.css`]; if (!text) throw new Error(`no readable styles/${n}.css`); return text; }).join("\n");
const css = Object.values(SHEETS).join("\n");

it("dims disabled settings navigation and keeps its cursor inactive", () => {
  const rule = css.match(/\.prefs-nav button:disabled,\s*\.prefs-found button:disabled\s*\{([^}]*)\}/)?.[1];
  expect(rule).toBeDefined();
  expect(rule).toMatch(/opacity:\s*\.45\s*;/);
  expect(rule).toMatch(/cursor:\s*default\s*(;|$)/);
});

it("limits navigation row and icon hover styling to enabled buttons", () => {
  expect(css).toMatch(/\.prefs-nav button:not\(:disabled\):hover\s*\{[^}]*background:\s*var\(--overlay\)/);
  expect(css).toMatch(/\.prefs-nav button:not\(:disabled\):hover svg\s*\{[^}]*color:\s*var\(--muted\)/);
});

it.each(SHEET_TEXTS)("excludes disabled navigation from every hover override in %s", (_file, stylesheet) => {
  expect(stylesheet).not.toMatch(/\.prefs-nav button:hover(?:\s|\{)/);
});

it.each(["prefs-nav", "studio"])("fills an enabled navigation row on hover in %s.css", (name) => {
  expect(sheet(name)).toMatch(/\.prefs-nav button:not\(:disabled\):hover\s*\{[^}]*background:/);
});

it("keeps the selected settings section's fill under the pointer in the light theme", () => {
  const studio = sheet("studio");
  const hover = studio.lastIndexOf(':root[data-theme="light"] .prefs-nav button:not(:disabled):hover');
  const selected = studio.match(/:root\[data-theme="light"\] \.prefs-nav button\[aria-selected="true"\]:not\(:disabled\):hover\s*\{([^}]*)\}/);
  expect(hover).toBeGreaterThan(-1);
  expect(selected).not.toBeNull();
  expect(selected![1]).toMatch(/background:\s*var\(--border\)/);
  expect(studio.indexOf(selected![0])).toBeGreaterThan(hover);
});

it("keeps the selected settings section's icon ink under the pointer", () => {
  const studio = sheet("studio");
  const rule = studio.match(/\.prefs-nav button\[aria-selected="true"\]:not\(:disabled\):hover svg\s*\{([^}]*)\}/);
  expect(rule).not.toBeNull();
  expect(rule![1]).toMatch(/color:\s*var\(--text\)/);
});
