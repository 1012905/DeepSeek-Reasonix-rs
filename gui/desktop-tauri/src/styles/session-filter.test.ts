import { expect, it } from "vitest";

const CSS = import.meta.glob(["./studio.css"], { query: "?raw", import: "default", eager: true }) as Record<string, string>;
const css = CSS["./studio.css"]!;

function rule(selector: string): string | undefined {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  return css.match(new RegExp(`${escaped}\\s*\\{([^}]*)\\}`))?.[1];
}

it("keeps the scope filter label on one line and keeps the trigger from shrinking", () => {
  const trigger = rule(".session-filter-trigger");
  expect(trigger).toBeDefined();
  expect(trigger).toMatch(/white-space:\s*nowrap/);
  expect(trigger).toMatch(/flex:\s*none/);

  const label = rule(".session-filter-trigger > span");
  expect(label).toBeDefined();
  expect(label).toMatch(/white-space:\s*nowrap/);
});

it("falls back to an icon-only filter when the rail container grows too narrow", () => {
  const tabs = rule(".projects-tabs");
  expect(tabs).toBeDefined();
  expect(tabs).toMatch(/container-type:\s*inline-size/);

  const narrowBlocks = [...css.matchAll(/@container\s*\(max-width:\s*219px\)\s*\{([\s\S]*?)\}/g)].map((m) => m[1]);
  expect(narrowBlocks.some((block) => /\.session-filter-trigger\s*>\s*span\s*\{\s*display:\s*none/.test(block))).toBe(true);
});
