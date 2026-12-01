import { expect, it } from "vitest";

const CSS = import.meta.glob(["./studio.css"], { query: "?raw", import: "default", eager: true }) as Record<string, string>;
const css = CSS["./studio.css"]!;

function rules(): { selector: string; body: string }[] {
  const out: { selector: string; body: string }[] = [];
  for (const m of css.matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
    out.push({ selector: m[1].trim().replace(/\s+/g, " "), body: m[2] });
  }
  return out;
}

function rule(selector: string): string | undefined {
  return rules().find((r) => r.selector === selector)?.body;
}

it("draws every effort and model pick inside its own grid track", () => {
  const pick = rule(".usage-pick");
  expect(pick).toBeDefined();
  expect(pick).toMatch(/width:\s*100%/);
  expect(pick).toMatch(/min-width:\s*0/);
  expect(pick).toMatch(/max-width:\s*100%/);
  expect(pick).toMatch(/box-sizing:\s*border-box/);
});

it("clips long connection text instead of overlapping the neighbour column", () => {
  const conn = rule(".usage-conn");
  expect(conn).toBeDefined();
  expect(conn).toMatch(/overflow:\s*hidden/);
  expect(conn).toMatch(/text-overflow:\s*ellipsis/);
});

it("aligns header and body cells on the same left edge", () => {
  const head = rule(".usage-hd > *");
  expect(head).toBeDefined();
  expect(head).toMatch(/text-align:\s*left/);

  const cells = rule(".usage-row > span");
  expect(cells).toBeDefined();
  expect(cells).toMatch(/text-align:\s*left/);
});

it("keeps the narrow-window one-column degradation intact", () => {
  expect(css).toMatch(/@media\s*\(max-width:\s*860px\)[\s\S]*?\.usage-hd\s*\{\s*display:\s*none/);
  expect(css).toMatch(/@media\s*\(max-width:\s*860px\)[\s\S]*?\.usage-row\s*\{[^}]*grid-template-columns:\s*minmax\(0,\s*1fr\)/);
});
