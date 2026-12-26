import { describe, expect, it } from "vitest";

const MOUNTED = import.meta.glob("./*.css", { query: "?raw", import: "default", eager: true }) as Record<string, string>;
const LEGACY = Object.values(MOUNTED).join("\n");

const SHEETS = import.meta.glob(
  ["../design/composer.css"],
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

const all = [LEGACY, SHEETS["../design/composer.css"] ?? ""].flatMap(narrowRules);

/** Declarations of one top-level rule, by exact selector text. */
function ruleDecls(css: string, selector: string): Map<string, string> | null {
  const at = css.indexOf(`${selector} {`);
  if (at < 0) return null;
  const open = at + selector.length + 1;
  return declarations(css.slice(open + 1, blockEnd(css, open)));
}

/** Rules sitting directly inside a named `@container` block. */
function containerRules(css: string, query: string): Rule[] {
  const out: Rule[] = [];
  for (const m of css.matchAll(new RegExp(`@container ${query.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}\\s*\\{`, "g"))) {
    const open = m.index + m[0].length - 1;
    const body = css.slice(open + 1, blockEnd(css, open));
    for (const r of body.matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
      out.push({ selector: r[1].trim(), decls: declarations(r[2]) });
    }
  }
  return out;
}

const composer = SHEETS["../design/composer.css"] ?? "";

describe("status bar row containment", () => {
  const bar = ruleDecls(composer, ".compose .statusbar");

  it("keeps the row on a single line", () => {
    expect(bar, ".compose .statusbar rule").not.toBeNull();
    // A wrapped second line had no space reserved for it and read as half out
    // of the card; the row must refuse to wrap and clip instead.
    expect(bar?.get("flex-wrap")).toBe("nowrap");
    expect(bar?.get("overflow")).toContain("hidden");
  });

  it("reserves clearance inside the card border", () => {
    // margin: <top> <sides> <bottom> — the bottom value is the gap to the
    // card's border, the side values keep the row off the rounded corners.
    const margin = (bar?.get("margin") ?? "").split(/\s+/);
    expect(margin.length, "margin shorthand").toBe(3);
    expect(parseFloat(margin[2]), "bottom margin px").toBeGreaterThanOrEqual(6);
    expect(parseFloat(margin[1]), "side margin px").toBeGreaterThanOrEqual(4);
  });

  it("keeps the figures whole when the row shrinks", () => {
    // Labels take the squeeze (ellipsis), the figures never do.
    expect(ruleDecls(composer, ".statusbar b")?.get("flex")).toContain("none");
    const label = ruleDecls(composer, ".statusbar > span:not(.sb-sep) > span:first-child");
    expect(label?.get("text-overflow")).toBe("ellipsis");
    expect(label?.get("overflow")).toContain("hidden");
  });

  it("collapses the same three figures keyed to the card width", () => {
    const rules = containerRules(composer, "conversation (max-width: 520px)");
    expect(rules.length, "card-keyed collapse block").toBeGreaterThan(0);
    for (const selector of [".sb-speed", ".sb-cache", ".sb-turns"]) {
      const rule = rules.find((r) => r.selector.includes(selector));
      expect(rule?.decls.get("display"), selector).toBe("none");
    }
    // Context and the session cost stay, as in the viewport tier.
    for (const selector of [".sb-context", ".sb-cost"]) {
      const rule = rules.find((r) => r.selector.includes(selector));
      expect(rule?.decls.get("display"), selector).not.toBe("none");
    }
  });
});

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
