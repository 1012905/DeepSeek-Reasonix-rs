import { expect, it } from "vitest";

const CSS = import.meta.glob(["./image-preview.css", "./dialogcenter.css", "./legacy.css"], { query: "?raw", import: "default", eager: true }) as Record<string, string>;
const preview = CSS["./image-preview.css"]!;
const dialogCenter = CSS["./dialogcenter.css"]!;
const legacy = CSS["./legacy.css"]!;

function rule(css: string, selector: string): string | undefined {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  return css.match(new RegExp(`${escaped}\\s*\\{([^}]*)\\}`))?.[1];
}

it("layers the preview as a fixed viewport overlay above the transcript", () => {
  const root = rule(preview, ".image-preview");
  expect(root).toBeDefined();
  expect(root).toMatch(/position:\s*fixed/);
  expect(root).toMatch(/inset:\s*var\(--chrome-h, 39px\) 0 0/);
  expect(root).toMatch(/box-sizing:\s*border-box/);
  expect(root).toMatch(/z-index:\s*60/);
  expect(root).toMatch(/display:\s*flex/);
});

it("keeps the toolbar row on one track and ellipsises long file names", () => {
  const bar = rule(preview, ".image-preview-bar");
  expect(bar).toBeDefined();
  expect(bar).toMatch(/display:\s*flex/);

  const name = rule(preview, ".image-preview-name");
  expect(name).toBeDefined();
  expect(name).toMatch(/overflow:\s*hidden/);
  expect(name).toMatch(/text-overflow:\s*ellipsis/);
  expect(name).toMatch(/white-space:\s*nowrap/);

  const gap = rule(preview, ".image-preview-gap");
  expect(gap).toBeDefined();
  expect(gap).toMatch(/flex:\s*1/);
});

it("centers the image and confines zoom and pan to the backdrop", () => {
  const view = rule(preview, ".image-preview-view");
  expect(view).toBeDefined();
  expect(view).toMatch(/display:\s*grid/);
  expect(view).toMatch(/place-items:\s*center/);
  expect(view).toMatch(/overflow:\s*hidden/);
});

it("keeps the hint row pinned under the view instead of flowing into the transcript", () => {
  const hint = rule(preview, ".image-preview-hint");
  expect(hint).toBeDefined();
  expect(hint).toMatch(/flex:\s*none/);
  expect(hint).toMatch(/text-align:\s*center/);
});

it("still reserves the title-bar compensation shared with the other veils", () => {
  expect(dialogCenter).toMatch(/:is\(\.fbk-veil, \.image-preview, \.cpv, \.agent-tx-scrim\)\s*\{\s*border-bottom:\s*var\(--chrome-h, 39px\) solid transparent;/);
});

it("registers the preview stylesheet through the legacy import list", () => {
  expect(legacy).toMatch(/@import\s+"\.\/image-preview\.css"\s+layer\(legacy\)/);
});
