import { describe, expect, it } from "vitest";

const SHEETS = import.meta.glob("./*.css", { query: "?raw", import: "default", eager: true }) as Record<string, string>;
const LEGACY = Object.values(SHEETS).join("\n");
const layer = (selector: string) => {
  const esc = selector.replace(/[.*+?^${}()|[\]\\>]/g, "\\$&");
  const body = LEGACY.match(new RegExp(`(?:^|\\n)\\s*${esc}\\s*\\{([^}]*)\\}`))?.[1] ?? "";
  return Number(body.match(/z-index:\s*(\d+)/)?.[1]);
};

describe("composer layers", () => {
  it("keeps the controls row, and the menus it opens, above the plan bar that floats over it", () => {
    expect(layer(".compose .row > *")).toBeGreaterThan(layer(".studio-todo"));
  });
});
