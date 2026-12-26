// What this file proves: the !important-unit count matches `cargo xtask lint`'s
// css-important rule byte-for-byte, the sheet mount order is the one the app
// actually imports, and the cascade comparator distinguishes a load-bearing
// !important from an inert one — including under a deliberately naive
// (sheet-order-blind) comparator, which must read the same fixtures wrongly.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import {
  adjudicateOne,
  buildCascade,
  buildRepoCascade,
  countImportantUnits,
  extractUnits,
  overlapTier,
  parseDeclarations,
  runRepo,
  sameCascadedProperty,
  specificity,
} from "./css-cascade.mjs";

const repoRoot = fileURLToPath(new URL("..", import.meta.url));
const read = (rel) => readFileSync(path.join(repoRoot, rel), "utf8");

const APP = "src/styles/app.css";
const STUDIO = "src/styles/studio.css";

test("the unit count reproduces the lint's css-important rule", () => {
  const app = countImportantUnits(read(path.join("GUI/desktop-tauri", APP)));
  const studio = countImportantUnits(read(path.join("GUI/desktop-tauri", STUDIO)));
  assert.equal(app, 19);
  assert.equal(studio, 69);
  assert.equal(app + studio, 88);
  // `cargo xtask lint` reads the record as a ceiling and reports a stale-high one
  // as slack, so a burn may land before the host lowers the record; exceeding it
  // is the only direction that fails.
  const baseline = JSON.parse(read("xtask/lint-baseline.json"));
  assert.ok(app + studio <= baseline.limits["css-important"], `measured ${app + studio} over the recorded ceiling ${baseline.limits["css-important"]}`);
  const charged = baseline.files;
  assert.ok(charged[`GUI/desktop-tauri/${APP}`]["css-important"] >= app, `${APP}: recorded ceiling below the measured count`);
  assert.ok(charged[`GUI/desktop-tauri/${STUDIO}`]["css-important"] >= studio, `${STUDIO}: recorded ceiling below the measured count`);
});

test("every counted occurrence maps to a declaration line or a named phantom", () => {
  for (const rel of [APP, STUDIO]) {
    const { units, counted, mapped } = extractUnits(rel);
    assert.equal(mapped, counted, `${rel}: occurrences must cover the counted units`);
    assert.equal(units.filter((u) => u.effective).length, counted, `${rel}: no unit may be a phantom and still be counted effective`);
  }
});

test("legacy.css mounts 66 sheets, app.css 2nd and studio.css 6th; design.css ends on the tool row", () => {
  const { legacy, design, sheets } = buildRepoCascade();
  assert.equal(legacy.length, 66);
  assert.equal(design.length, 27);
  assert.equal(legacy[1].name, "app.css");
  assert.equal(legacy[5].name, "studio.css");
  assert.equal(legacy[1].line, 3);
  assert.equal(legacy[5].line, 7);
  // The wide tool row's order is a design-layer decision, and it is the last one:
  // the fold sheets it answers are mounted before it, so no knob is needed to win.
  const last = design[design.length - 1];
  assert.equal(last.name, "turntools.css");
  assert.equal(last.layer, "design");
  // The "index 3 / index 7" belief counts legacy.css itself as a sheet, but the
  // wrapper carries no declarations, so no style ever competes from that slot.
  const wrapperText = read("GUI/desktop-tauri/src/styles/legacy.css");
  assert.ok(!/[^;\s]\s*\{/.test(wrapperText), "legacy.css must stay a pure @import wrapper");
  const appIdx = sheets.findIndex((s) => s.file.endsWith("src/styles/app.css"));
  const studioIdx = sheets.findIndex((s) => s.file.endsWith("src/styles/studio.css"));
  assert.equal(appIdx, 2);
  assert.equal(studioIdx, 6);
  assert.ok(appIdx < studioIdx);
});

function fixture(cascadeDefs, unitFile, opts = {}) {
  const sheets = cascadeDefs.map(({ file, layer, css }) => ({
    file,
    layer,
    scoped: false,
    ...{ decls: parseDeclarations(css, file).decls },
  }));
  const cascade = buildCascade(sheets);
  const d = cascade.decls.find((x) => x.file === unitFile && x.important);
  assert.ok(d, `fixture: ${unitFile} must carry the !important unit`);
  const unit = {
    prop: d.prop,
    selectors: [d.selector],
    mediaKey: d.mediaKey,
    file: d.file,
    line: d.line,
    sheetIdx: d.sheetIdx,
    layerRank: d.layerRank,
    src: d.src,
  };
  return adjudicateOne(cascade, unit, opts);
}

test("negative control: the comparator reads a load-bearing !important as load-bearing", () => {
  // An earlier sheet holds the strictly more specific rule; without the
  // !important the earlier sheet wins. This is the standing claim's mechanism.
  const row = fixture([
    { file: "a.css", layer: "legacy", css: "#x.y { color: red }" },
    { file: "b.css", layer: "legacy", css: "#x { color: blue !important }" },
  ], "b.css");
  assert.equal(row.outcome, "SUPPRESSES_EARLIER");
  assert.equal(row.competitor, "a.css:1#0");
});

test("negative control: the comparator reads an inert !important as inert", () => {
  // The unit already wins on plain source order; removing the knob changes
  // which declaration wins on nothing.
  const row = fixture([
    { file: "a.css", layer: "legacy", css: ".x { color: red }" },
    { file: "b.css", layer: "legacy", css: ".x { color: blue !important }" },
  ], "b.css");
  assert.equal(row.outcome, "SUPPRESSES_LATER");
  assert.equal(row.inert, true);
});

test("negative control: layer order decides important-vs-important, not mount index", () => {
  // Legacy beats design under !important (reversed layer order), so removing
  // the knob flips the winner to the later design layer.
  const row = fixture([
    { file: "l.css", layer: "legacy", css: ".k { color: red !important }" },
    { file: "d.css", layer: "design", css: ".k { color: blue !important }" },
  ], "l.css");
  assert.equal(row.outcome, "SUPPRESSES_LATER");
  assert.equal(row.laterFlip, true);
  assert.notEqual(row.inert, true);
});

test("a sheet-order-blind comparator gets the position-decided fixtures wrong", () => {
  // Equal specificity, the rival mounted AFTER the !important: today the
  // important wins; without it the later sheet wins. That flip exists only
  // because the comparator reads source position, so the naive reading —
  // "removal changes nothing" — is exactly the conflation this gate bans.
  const defs = [
    { file: "a.css", layer: "legacy", css: ".m { color: blue !important }" },
    { file: "b.css", layer: "legacy", css: ".m { color: red }" },
  ];
  const later = fixture(defs, "a.css");
  assert.equal(later.laterFlip, true);
  assert.notEqual(later.inert, true);
  const naive = fixture(defs, "a.css", { naive: true });
  assert.equal(naive.inert, true); // naive claims it safe — wrong, and the test says so
  // Layer direction likewise: legacy-vs-design important ties are decided by
  // the reversed layer order, which the naive comparator throws away.
  const layerDefs = [
    { file: "l.css", layer: "legacy", css: ".k { color: red !important }" },
    { file: "d.css", layer: "design", css: ".k { color: blue !important }" },
  ];
  const layerCase = fixture(layerDefs, "l.css");
  assert.equal(layerCase.laterFlip, true);
  const naiveLayer = fixture(layerDefs, "l.css", { naive: true });
  assert.equal(naiveLayer.inert, true);
});

test("negative control: a later shorthand competes with an earlier longhand", () => {
  // `studio.css:862 padding-left` is the unit the prop-string model read as
  // inert; the same selector carries a later `padding` shorthand that wins the
  // moment the knob is dropped, so the shorthand must enter the pool.
  const row = fixture([
    { file: "a.css", layer: "legacy", css: ".x { padding-left: 34px !important }\n.x { padding: 0 }\n" },
  ], "a.css");
  assert.equal(row.outcome, "CONFLICTS_WITHIN_SHEET");
  assert.equal(row.competitor, "a.css:2#0");
  assert.notEqual(row.inert, true);
});

test("negative control: a design-layer shorthand blocks a legacy longhand", () => {
  // `border` writes `border-style`, so a legacy `.flow .opt-other` keeps its
  // !important against a later design-layer border, not against sheet position.
  const row = fixture([
    { file: "l.css", layer: "legacy", css: ".o { border-style: dashed !important }\n" },
    { file: "d.css", layer: "design", css: ".o { border: 1px solid }\n" },
  ], "l.css");
  assert.equal(row.outcome, "SUPPRESSES_LATER");
  assert.equal(row.laterFlip, true);
  assert.notEqual(row.inert, true);
});

test("specificity and overlap tiers follow the documented shape", () => {
  assert.deepEqual(specificity("#a.b c:nth-of-type(2)"), [1, 2, 1]);
  assert.deepEqual(specificity(":where(#zz) .y"), [0, 1, 0]);
  assert.deepEqual(specificity(":is(#big, .small) .y"), [1, 1, 0]);
  assert.equal(overlapTier(".pip[data-settled]", ".pip[data-failed]"), "strong");
  assert.equal(overlapTier(".flow .opt-other", ".btn[data-x]"), "weak");
  assert.equal(overlapTier("button", ".x"), "weak");
  assert.equal(overlapTier("#one", "#two"), "none");
  assert.equal(overlapTier("*", ".x"), "strong");
  assert.ok(sameCascadedProperty("border", "border-style"));
  assert.ok(sameCascadedProperty("padding-inline", "padding-left"));
  assert.ok(sameCascadedProperty("all", "z-index"));
  assert.ok(!sameCascadedProperty("padding", "margin"));
  assert.ok(!sameCascadedProperty("border-color", "border-style"));
});

test("the repo inventory decides all 88 units with a named competitor where it claims conflict", () => {
  const { rows } = runRepo();
  assert.equal(rows.length, 88);
  const allowed = new Set(["SUPPRESSES_LATER", "SUPPRESSES_EARLIER", "CONFLICTS_WITHIN_SHEET", "UNRESOLVED"]);
  for (const r of rows) {
    assert.ok(allowed.has(r.outcome), `row ${r.file}:${r.line} outcome ${r.outcome}`);
    if (r.outcome === "CONFLICTS_WITHIN_SHEET" || r.outcome === "SUPPRESSES_EARLIER") {
      assert.match(r.competitor, /^.+:\d+#\d+$/, `row ${r.file}:${r.line} must name its competitor`);
      assert.notEqual(r.competitor, `${r.file}:${r.line}#0`, "a unit may not compete with itself");
    }
    if (r.outcome === "SUPPRESSES_LATER") assert.ok(r.inert === true || r.laterFlip === true);
  }
  const earlier = rows.filter((r) => r.outcome === "SUPPRESSES_EARLIER");
  // Sheet position is not what makes these units load-bearing; one is decided
  // against an EARLIER sheet, and only because `animation` writes
  // `animation-play-state`. Any new entry here means the layer-ranked reading
  // below has to be re-adjudicated rather than re-assumed.
  assert.deepEqual(
    earlier.map((r) => `${r.file}:${r.line}<${r.competitor}`),
    ["GUI/desktop-tauri/src/styles/studio.css:863<GUI/desktop-tauri/src/styles/app.css:3927#2"],
    "units suppressing an earlier sheet",
  );
  const inert = rows.filter((r) => r.inert);
  // Nothing in the recorded budget is provably inert: every unit names a
  // competitor that wins the moment the knob is dropped. A unit landing here is
  // debt that can be paid, so the pull request deletes it instead of pinning it.
  assert.deepEqual(
    inert.map((r) => `${r.file}:${r.line}#${r.prop}`),
    [],
    "inert !important units must be removed rather than recorded",
  );
  const orderUnits = rows.filter((r) => r.prop === "order").map((r) => `${r.file}:${r.line}`);
  // The tool row moved to the design layer, so its order is decided by layer
  // position; a knob returning here is this slice's debt coming back.
  assert.deepEqual(orderUnits, [], "no counted unit may pin an `order` with a knob");
  const laterFlips = rows.filter((r) => r.laterFlip).length;
  const conflicts = rows.filter((r) => r.outcome === "CONFLICTS_WITHIN_SHEET").length;
  const unresolved = rows.filter((r) => r.outcome === "UNRESOLVED").length;
  console.log(`inventory: total 88 · inert(removable today) ${inert.length} · later-sheet flips ${laterFlips} · same-sheet conflicts ${conflicts} · unresolved ${unresolved} · earlier-sheet ${earlier.length}`);
});
