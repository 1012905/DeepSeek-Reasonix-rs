import { describe, expect, it } from "vitest";
import { maxMountedGroups, OVERSCAN_GROUPS, windowFor } from "./virtual_window";

const COUNT = 5000;

describe("the transcript render window", () => {
  it("mounts only a bounded slice at the top, never the whole list", () => {
    const w = windowFor(COUNT, 0, 800);
    expect(w.start).toBe(0);
    expect(w.topPad).toBe(0);
    expect(w.end).toBeGreaterThan(0);
    expect(w.end).toBeLessThan(COUNT);
    expect(w.end - w.start).toBeLessThanOrEqual(maxMountedGroups(COUNT));
  });

  it("keeps the row under the scroll position inside the slice", () => {
    const row = 2500;
    const w = windowFor(COUNT, row * 120, 800);
    expect(w.start).toBeLessThanOrEqual(row);
    expect(w.end).toBeGreaterThan(row);
    expect(w.start).toBeGreaterThanOrEqual(0);
    expect(w.end).toBeLessThanOrEqual(COUNT);
  });

  it("pins the tail at the bottom with no bottom spacer", () => {
    const w = windowFor(COUNT, COUNT * 120, 800);
    expect(w.end).toBe(COUNT);
    expect(w.bottomPad).toBe(0);
    expect(w.start).toBeGreaterThan(0);
  });

  it("never mounts more than the bound across the whole scroll range", () => {
    for (const scroll of [0, 500, 1200, 2500, 3800, 4999]) {
      const w = windowFor(COUNT, scroll * 120, 800);
      expect(w.end - w.start).toBeLessThanOrEqual(maxMountedGroups(COUNT));
    }
  });

  it("renders nothing for an empty transcript", () => {
    const w = windowFor(0, 0, 800);
    expect(w).toEqual({ start: 0, end: 0, topPad: 0, bottomPad: 0 });
  });

  it("clamps out-of-range scroll positions without negative indices", () => {
    const above = windowFor(COUNT, -4000, 800);
    expect(above.start).toBe(0);
    const below = windowFor(COUNT, COUNT * 120 + 999_999, 800);
    expect(below.end).toBe(COUNT);
  });

  it("falls back to a viewport when layout has no height yet", () => {
    const w = windowFor(COUNT, 0, 0);
    expect(w.end - w.start).toBeLessThanOrEqual(maxMountedGroups(COUNT));
  });

  it("keeps the overscan band around the visible rows", () => {
    const row = 100;
    const w = windowFor(COUNT, row * 120, 800);
    expect(w.start).toBeGreaterThanOrEqual(row - OVERSCAN_GROUPS);
    expect(w.end).toBeLessThanOrEqual(row + Math.ceil(800 / 120) + OVERSCAN_GROUPS);
  });
});
