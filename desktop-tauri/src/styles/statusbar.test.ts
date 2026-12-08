import { describe, expect, it } from "vitest";

const SHEETS = import.meta.glob(
  ["./app.css", "./studio.css", "../design/composer.css"],
  { query: "?raw", import: "default", eager: true },
) as Record<string, string>;

interface Rule {
  selector: string;
  decls: Map<string, string>;
}

function blockEnd(css: string, open: number): number {
  let depth = 0;
  for (let i = open; i < css.length; i++) {
    if (css[i] === "{") depth++;
    else if (css[i] === "}" && --depth === 0) return i;
  }
  return css.length;
}

function declarations(body: string): Map<string, string> {
  const out = new Map<string, string>();
  for (const part of body.split(";")) {
    const at = part.indexOf(":");
    if (at > 0) out.set(part.slice(0, at).trim(), part.slice(at + 1).trim());
  }
  return out;
}

/** Rules sitting directly inside the viewport's 1200px collapse block. */
function narrowRules(css: string): Rule[] {
  const out: Rule[] = [];
  for (const m of css.matchAll(/@media \(max-width:\s*1200px\)\s*\{/g)) {
    const open = m.index + m[0].length - 1;
    const end = blockEnd(css, open);
    const body = css.slice(open + 1, end);
    for (const r of body.matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
      out.push({ selector: r[1].trim(), decls: declarations(r[2]) });
    }
  }
  return out;
}

const all = Object.values(SHEETS).flatMap(narrowRules);

describe("status bar narrow collapse", () => {
  it("finds the 1200px collapse rules", () => {
    expect(all.length).toBeGreaterThan(0);
  });

  it("hides speed, cache and turns below 1200px", () => {
    const hidden = [".sb-speed", ".sb-cache", ".sb-turns"];
    for (const selector of hidden) {
      const rule = all.find((r) => r.selector.includes(selector));
      expect(rule?.decls.get("display"), selector).toBe("none");
    }
  });

  it("keeps context and the session cost below 1200px", () => {
    for (const selector of [".sb-context", ".sb-cost"]) {
      const rule = all.find((r) => r.selector.includes(selector));
      expect(rule?.decls.get("display"), selector).not.toBe("none");
    }
  });
});
