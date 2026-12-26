import { describe, expect, it } from "vitest";

const SHEETS = import.meta.glob("./*.css", { query: "?raw", import: "default", eager: true }) as Record<string, string>;

describe("the docked pane's grid", () => {
  const css = SHEETS["./columns.css"]!;
  const rule = css.match(/\.pane:has\(> \.pbody\[data-dock\]\) \{\s*display: grid;\s*grid-template:([^;]*);/);

  it("is found", () => {
    expect(rule).not.toBeNull();
  });

  it("runs the browser column down every row, from the top of the pane", () => {
    const rows = [...rule![1].split("/")[0].matchAll(/"([^"]+)"/g)].map((m) => m[1].trim().split(/\s+/));
    expect(rows.map((r) => r[0])).toEqual(["find", "body", "compose"]);
    expect(rows.map((r) => r[1])).toEqual(["side", "side", "side"]);
  });
});
