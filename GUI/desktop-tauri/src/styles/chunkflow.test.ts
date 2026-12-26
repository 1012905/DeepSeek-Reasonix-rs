import { describe, expect, it } from "vitest";

const SHEETS = import.meta.glob("./*.css", { query: "?raw", import: "default", eager: true }) as Record<string, string>;
const SHEET_TEXTS = Object.entries(SHEETS).map(([file, text]) => [file.slice(2), text] as [string, string]);
const sheet = (...names: string[]) => names.map((n) => { const text = SHEETS[`./${n}.css`]; if (!text) throw new Error(`no readable styles/${n}.css`); return text; }).join("\n");

describe("a transcript row's height", () => {
  it("is never an estimate swapped for a measurement as the row scrolls into view", () => {
    for (const [name, css] of SHEET_TEXTS) {
      for (const m of css.matchAll(/([^{}]*\.chunk[^{}]*)\{([^{}]*)\}/g)) {
        expect(m[2], `${name}: ${m[1].trim()}`).not.toMatch(/content-visibility\s*:\s*auto/);
      }
    }
  });
});

describe("a prompt card's body shadow", () => {
  const card = sheet("studio").match(
    /\.flow \.call\[data-prompt\] > \.c,\s*\.flow \.call\[data-prompt\] > \.c:has\(\.apv:not\(\[data-sealed\]\)\)\s*\{([^}]*)\}/,
  )?.[1] ?? "";

  it("is flat by cascade, so the rule needs no !important to hold it", () => {
    expect(card).toContain("box-shadow: none;");
    expect(card).not.toMatch(/box-shadow:[^;]*!important/);
  });

  it("outranks the one other shadow any card body is given", () => {
    const rivals: string[] = [];
    for (const [name, css] of SHEET_TEXTS) {
      for (const m of css.matchAll(/([^{}]*\.c(?![\w-])[^{}]*)\{([^{}]*)\}/g)) {
        for (const v of m[2].matchAll(/box-shadow:\s*([^;]+)/g)) rivals.push(`${name}: ${v[1].trim()}`);
      }
    }
    expect(rivals.sort()).toEqual(["output-find.css: var(--shadow-float)", "studio.css: none", "studio.css: none", "studio.css: none"]);
  });
});
