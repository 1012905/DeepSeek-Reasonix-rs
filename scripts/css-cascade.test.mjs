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
  layeredSheets,
  overlapTier,
  parseDeclarations,
  runRepo,
  sameCascadedProperty,
  specificity,
} from "./css-cascade.mjs";

const repoRoot = fileURLToPath(new URL("..", import.meta.url));
const read = (rel) => readFileSync(path.join(repoRoot, rel), "utf8");

// The adjudication covers the sheets the lint charges for size, read from that
// declaration rather than copied here.
const SHEETS = layeredSheets();
const COUNTS = SHEETS.map((rel) => countImportantUnits(read(path.join("GUI/desktop-tauri", rel))));
const TOTAL = COUNTS.reduce((sum, count) => sum + count, 0);

test("the unit count reproduces the lint's css-important rule", () => {
  // A scope the lint has emptied turns this harness into a green that never ran.
  assert.ok(SHEETS.length > 0, "the lint names no layered sheet, so nothing is counted");
  for (const [at, count] of COUNTS.entries()) {
    assert.equal(count, 0, `${SHEETS[at]}: a layered sheet may not carry !important`);
  }
  // `cargo xtask lint` reads the record as a ceiling and reports a stale-high one
  // as slack, so a burn may land before the host lowers the record; exceeding it
  // is the only direction that fails.
  const baseline = JSON.parse(read("xtask/lint-baseline.json"));
  assert.ok(TOTAL <= baseline.limits["css-important"], `measured ${TOTAL} over the recorded ceiling ${baseline.limits["css-important"]}`);
  const charged = baseline.files;
  for (const [at, count] of COUNTS.entries()) {
    const key = `GUI/desktop-tauri/${SHEETS[at]}`;
    assert.ok((charged[key]?.["css-important"] ?? 0) >= count, `${key}: recorded ceiling below the measured count`);
  }
});

test("every counted occurrence maps to a declaration line or a named phantom", () => {
  for (const rel of SHEETS) {
    const { units, counted, mapped } = extractUnits(rel);
    assert.equal(mapped, counted, `${rel}: occurrences must cover the counted units`);
    assert.equal(units.filter((u) => u.effective).length, counted, `${rel}: no unit may be a phantom and still be counted effective`);
  }
});

test("legacy.css mounts 97 sheets in wrapper order, shell 2nd and studio.css 37th; design.css ends on the surfaces row", () => {
  const { legacy, design, sheets } = buildRepoCascade();
  assert.equal(legacy.length, 97);
  assert.equal(design.length, 28);
  assert.equal(legacy[1].name, "shell.css");
  assert.equal(legacy[1].line, 3);
  const studioAt = legacy.findIndex((s) => s.name === "studio.css");
  assert.equal(studioAt, 36);
  assert.equal(legacy[studioAt].line, 38);
  // A missing import target drops out of `sheets` and lands in `notes`, so the
  // mounted stream is checked slot by slot against the wrapper, not by count.
  legacy.concat(design).forEach((imp, at) => {
    assert.equal(sheets[at + 1]?.file, `GUI/desktop-tauri/${imp.rel.replace(/\\/g, "/")}`, `mount slot ${at}`);
  });
  // A normal declaration in the last design sheet outranks every legacy rule, so
  // a legacy flag that only beat the design layer belongs here, unflagged.
  const last = design[design.length - 1];
  assert.equal(last.name, "surfaces.css");
  assert.equal(last.layer, "design");
  // The wrapper itself is not a mount slot: it carries no declarations, so no
  // style ever competes from it, and index.html's inline style owns slot 0.
  const wrapperText = read("GUI/desktop-tauri/src/styles/legacy.css");
  assert.ok(!/[^;\s]\s*\{/.test(wrapperText), "legacy.css must stay a pure @import wrapper");
  const shellIdx = sheets.findIndex((s) => s.file.endsWith("src/styles/shell.css"));
  const studioIdx = sheets.findIndex((s) => s.file.endsWith("src/styles/studio.css"));
  assert.equal(shellIdx, 2);
  assert.equal(studioIdx, 37);
  assert.ok(shellIdx < studioIdx);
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

test("the repo inventory is empty: every counted unit was retired by layer rank", () => {
  const { rows } = runRepo();
  assert.equal(rows.length, 0);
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
  // No counted unit may be load-bearing against an EARLIER sheet: that outcome is
  // a layer-ranked reading the burn has to re-adjudicate rather than re-assume, so
  // a new entry here fails the run instead of joining the list.
  assert.deepEqual(
    earlier.map((r) => `${r.file}:${r.line}<${r.competitor}`),
    [],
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
  console.log(`inventory: total ${rows.length} · inert(removable today) ${inert.length} · later-sheet flips ${laterFlips} · same-sheet conflicts ${conflicts} · unresolved ${unresolved} · earlier-sheet ${earlier.length}`);
});
