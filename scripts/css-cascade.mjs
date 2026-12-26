// What this file proves: for every !important unit the xtask lint counts in the
// layered sheets it names, whether removing it changes the cascade winner.
// Read-only: it edits no CSS, no baseline, and runs no Cargo.
import { readFileSync, readdirSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const repoRoot = fileURLToPath(new URL("..", import.meta.url));
const tauri = (p) => path.join(repoRoot, "GUI", "desktop-tauri", p);

export const LAYER_RANK = { legacy: 0, design: 1, unlayered: 2 };
const COND_ATS = new Set(["media", "supports", "scope", "container"]);
const SKIP_BLOCK_ATS = new Set([
  "keyframes", "-webkit-keyframes", "font-face", "property", "page",
  "viewport", "counter-style", "font-feature-values", "layer",
]);

const IMPORTANT_RE = /!([ \t\n\f\r]*)important/g;

// ---- counting parity with xtask/src/lint/rules.rs --------------------------

// Mirrors strip_block_comments: comments blanked out, byte offsets preserved.
export function stripCommentsInline(text) {
  let out = "";
  let i = 0;
  while (i < text.length) {
    if (text[i] === "/" && text[i + 1] === "*") {
      i += 2;
      while (i < text.length && !(text[i] === "*" && text[i + 1] === "/")) {
        out += text[i] === "\n" ? "\n" : " ";
        i += 1;
      }
      i += 2;
      continue;
    }
    out += text[i];
    i += 1;
  }
  return out;
}

// Mirrors count_important: "!" + ascii-space* + "important" anywhere outside
// block comments — strings, keyframe steps and shorthands all included.
export function countImportantUnits(rawText) {
  return [...stripCommentsInline(rawText).matchAll(IMPORTANT_RE)].length;
}

// ---- selector model ---------------------------------------------------------

function splitTop(text, seps) {
  const parts = [];
  let depth = 0;
  let cur = "";
  for (const ch of text) {
    if ("([{".includes(ch)) depth += 1;
    if (")]}".includes(ch)) depth -= 1;
    if (depth === 0 && seps.includes(ch)) {
      parts.push(cur);
      cur = "";
      continue;
    }
    cur += ch;
  }
  parts.push(cur);
  return parts;
}

function lastCompound(selector) {
  const tokens = splitTop(String(selector).trim(), " >+~").filter((t) => t.trim());
  return (tokens[tokens.length - 1] || "").trim();
}

function compoundAtoms(compound) {
  const atoms = {
    type: null, ids: new Set(), classes: new Set(),
    attrs: [], pseudoElem: null, unknown: false,
  };
  let rest = compound;
  let first = true;
  while (rest.length) {
    const c = rest[0];
    let m;
    if (c === "#") m = /^#[-\w\\]+/.exec(rest), m && atoms.ids.add(m[0].slice(1));
    else if (c === ".") m = /^\.[-\w\\]+/.exec(rest), m && atoms.classes.add(m[0].slice(1));
    else if (c === "[") {
      m = /^\[([^\]=~|^$*]+)(?:([~|^$*]?=)\s*"?'?([^"'\]]*)"?'?)?\]/.exec(rest);
      if (m) atoms.attrs.push({ name: m[1].trim(), op: m[2] || null, val: m[3] ?? null });
      else atoms.unknown = true;
    } else if (c === ":") {
      m = /^::?[-\w]+(\([^()]*(?:\([^()]*\)[^()]*)*\))?/.exec(rest);
      if (!m) atoms.unknown = true;
      else if (m[0].startsWith("::")) atoms.pseudoElem = m[0].toLowerCase();
    } else if (c === "*") m = "*";
    else if (first && /^[-\w]+/.test(rest)) {
      m = /^[-\w]+/.exec(rest);
      atoms.type = m[0].toLowerCase();
    } else atoms.unknown = true;
    if (atoms.unknown) break;
    rest = rest.slice(m === "*" ? 1 : m[0].length);
    first = false;
  }
  return atoms;
}

// Conservative: true when one element could plausibly match both; unknown
// compound shapes count as overlapping, never as a clean non-competition.
function compoundsConflict(A, B) {
  if (A.type && B.type && A.type !== "*" && B.type !== "*" && A.type !== B.type) return false;
  if (A.ids.size && B.ids.size && [...A.ids].every((x) => !B.ids.has(x))) return false;
  if (A.pseudoElem && B.pseudoElem && A.pseudoElem !== B.pseudoElem) return false;
  for (const ea of A.attrs) {
    for (const eb of B.attrs) {
      if (ea.name === eb.name && ea.op === "=" && eb.op === "=" && ea.val !== eb.val) return false;
    }
  }
  return true;
}

export function selectorsMayOverlap(a, b) {
  return overlapTier(a, b) !== "none";
}

// "strong": the rightmost compounds share an id/class/attribute/type anchor, or
// a shape is unparseable — the usual same-target case. "weak": compatible but
// anchored on nothing common; it needs one element to carry both unrelated
// atom sets, so it can suggest competition but never adjudicate it.
export function overlapTier(a, b) {
  const A = compoundAtoms(lastCompound(a));
  const B = compoundAtoms(lastCompound(b));
  if (A.unknown || B.unknown) return "strong";
  if (!compoundsConflict(A, B)) return "none";
  const shareId = [...A.ids].some((x) => B.ids.has(x));
  const shareClass = [...A.classes].some((x) => B.classes.has(x));
  const shareAttr = A.attrs.some((ea) => B.attrs.some((eb) => ea.name === eb.name));
  const shareType = A.type && B.type && (A.type === B.type || A.type === "*" || B.type === "*");
  if (shareId || shareClass || shareAttr || shareType) return "strong";
  if (!A.ids.size && !A.classes.size && !A.attrs.length && !A.type) return "strong";
  if (!B.ids.size && !B.classes.size && !B.attrs.length && !B.type) return "strong";
  return "weak";
}

export function specificity(selector) {
  let ids = 0;
  let others = 0;
  let types = 0;
  let rest = String(selector).trim();
  while (rest.length) {
    const ch = rest[0];
    if (ch === "#") {
      ids += 1;
      rest = rest.replace(/^#[-\w\\]+/, "");
    } else if (ch === ".") {
      others += 1;
      rest = rest.replace(/^\.[-\w\\]+/, "");
    } else if (ch === "[") {
      let depth = 1;
      let i = 1;
      while (i < rest.length && depth) {
        if (rest[i] === "[") depth += 1;
        if (rest[i] === "]") depth -= 1;
        i += 1;
      }
      others += 1;
      rest = rest.slice(i);
    } else if (ch === ":") {
      const m = /^::?[-\w]+(\((?:[^()]|\([^()]*\))*\))?/.exec(rest);
      if (!m) {
        rest = rest.slice(1);
        continue;
      }
      const name = m[0].toLowerCase();
      const args = m[1] ? m[1].slice(1, -1) : null;
      if (name.startsWith("::")) types += 1;
      else if (args !== null) {
        const fn = name.slice(1, name.indexOf("("));
        if (fn === "where") {
          // contributes nothing
        } else if (fn === "is" || fn === "not" || fn === "has" || fn === "matches" || fn === "-moz-any" || fn === "-webkit-any") {
          const inner = splitTop(args, ",").map((part) => specificity(part));
          inner.sort((x, y) => y[0] - x[0] || y[1] - x[1] || y[2] - x[2]);
          if (inner[0]) {
            ids += inner[0][0];
            others += inner[0][1];
            types += inner[0][2];
          }
        } else others += 1;
      } else others += 1;
      rest = rest.slice(m[0].length);
    } else if (/[ >+~]/.test(ch) || ch === "|") {
      rest = rest.slice(1);
    } else if (ch === "*") {
      rest = rest.slice(1);
    } else if (/^[-\w\\]+/.test(rest)) {
      types += 1;
      rest = rest.replace(/^[-\w\\]+/, "");
    } else rest = rest.slice(1);
  }
  return [ids, others, types];
}

// ---- stylesheet parser ------------------------------------------------------

class Lines {
  constructor(text) {
    this.starts = [0];
    for (let i = 0; i < text.length; i += 1) if (text[i] === "\n") this.starts.push(i + 1);
  }
  of(pos) {
    let lo = 0;
    let hi = this.starts.length - 1;
    while (lo < hi) {
      const mid = (lo + hi + 1) >> 1;
      if (this.starts[mid] <= pos) lo = mid;
      else hi = mid - 1;
    }
    return lo + 1;
  }
}

// Declarations with absolute occurrence offsets. Blocks under @keyframes,
// @font-face, @property and friends hold no element cascade, so they are
// skipped here and land on the phantom side of the unit mapping.
export function parseDeclarations(rawText, file) {
  const text = stripCommentsInline(rawText);
  const lines = new Lines(text);
  const decls = [];
  const stack = [{ kind: "root", media: [], selector: null, bodyStart: 0 }];
  let buf = "";
  let inString = null;
  let escape = false;
  for (let i = 0; i < text.length; i += 1) {
    const ch = text[i];
    if (inString) {
      buf += ch;
      if (escape) escape = false;
      else if (ch === "\\") escape = true;
      else if (ch === inString) inString = null;
      continue;
    }
    if (ch === '"' || ch === "'") {
      inString = ch;
      buf += ch;
      continue;
    }
    if (ch === "{") {
      const prelude = buf.trim();
      const parent = stack[stack.length - 1];
      if (parent.kind === "skip") {
        // Keyframe steps and descriptor blocks are not part of the element
        // cascade; keep them skipped through their own braces.
        stack.push({ kind: "skip", media: parent.media, selector: null, bodyStart: i + 1 });
        buf = "";
        continue;
      }
      let kind = "rule";
      let media = parent.media;
      if (prelude.startsWith("@")) {
        const name = (/^@([-\w]+)/.exec(prelude)?.[1] || "").toLowerCase();
        if (COND_ATS.has(name)) {
          kind = "cond";
          media = parent.media.concat(prelude.replace(/\s+/g, " "));
        } else if (!SKIP_BLOCK_ATS.has(name)) kind = "cond";
        else kind = "skip";
      }
      const selector = kind === "rule"
        ? (parent.kind === "rule" ? `${parent.selector} ${prelude}` : prelude)
        : null;
      stack.push({ kind, media, selector, bodyStart: i + 1 });
      buf = "";
      continue;
    }
    if (ch === "}") {
      const ctx = stack.pop();
      if (ctx.kind === "rule") commitDeclarations(decls, file, ctx, buf, lines);
      const top = stack[stack.length - 1];
      if (top && top.kind === "rule") top.bodyStart = i + 1;
      buf = "";
      continue;
    }
    if (ch === ";") {
      const ctx = stack[stack.length - 1];
      if (ctx.kind === "rule") {
        commitDeclarations(decls, file, ctx, buf, lines);
        ctx.bodyStart = i + 1;
      }
      buf = "";
      continue;
    }
    buf += ch;
  }
  return { decls, lines, stripped: text };
}

function commitDeclarations(decls, file, ctx, body, lines) {
  let cursor = ctx.bodyStart;
  for (const piece of splitTop(body, ";")) {
    const lead = piece.length - piece.trimStart().length;
    const declText = piece.trim();
    const startAbs = cursor + lead;
    cursor += piece.length + 1;
    if (!declText) continue;
    const m = /^\*?([-\w]+)\s*:/.exec(declText);
    if (!m) continue;
    const occurrences = [...declText.matchAll(IMPORTANT_RE)];
    const last = occurrences[occurrences.length - 1];
    // CSS puts the priority knob in the value's last slot; an occurrence in a
    // string or mid-value never makes the declaration important.
    const trailing = occurrences.length > 0 && last.index + last[0].length === declText.replace(/[ \t\n\f\r]+$/, "").length;
    decls.push({
      file,
      line: lines.of(startAbs),
      selector: ctx.selector,
      selectors: splitTop(ctx.selector, ",").map((s) => s.trim()).filter(Boolean),
      mediaKey: ctx.media.join(" && "),
      prop: m[1].toLowerCase(),
      text: declText,
      important: trailing,
      occurrences: occurrences.map((o) => ({
        at: startAbs + o.index,
        trailing: trailing && o.index === last.index,
      })),
    });
  }
}

// The cascade adjudicates per longhand, so `padding` competes with
// `padding-left` and `border` with `border-style`. A "|rtl" entry reaches that
// physical longhand only in a left-to-right writing mode.
const SHORTHAND_LONGHANDS = {
  padding: ["padding-top", "padding-right", "padding-bottom", "padding-left"],
  margin: ["margin-top", "margin-right", "margin-bottom", "margin-left"],
  "padding-inline": ["padding-left|rtl", "padding-right|rtl"],
  "padding-block": ["padding-top", "padding-bottom"],
  "margin-inline": ["margin-left|rtl", "margin-right|rtl"],
  "margin-block": ["margin-top", "margin-bottom"],
  border: ["border-top-width", "border-top-style", "border-top-color",
    "border-right-width", "border-right-style", "border-right-color",
    "border-bottom-width", "border-bottom-style", "border-bottom-color",
    "border-left-width", "border-left-style", "border-left-color"],
  "border-top": ["border-top-width", "border-top-style", "border-top-color"],
  "border-right": ["border-right-width", "border-right-style", "border-right-color"],
  "border-bottom": ["border-bottom-width", "border-bottom-style", "border-bottom-color"],
  "border-left": ["border-left-width", "border-left-style", "border-left-color"],
  "border-inline": ["border-left-width|rtl", "border-right-width|rtl",
    "border-left-style|rtl", "border-right-style|rtl",
    "border-left-color|rtl", "border-right-color|rtl"],
  "border-block": ["border-top-width", "border-bottom-width", "border-top-style",
    "border-bottom-style", "border-top-color", "border-bottom-color"],
  "border-width": ["border-top-width", "border-right-width", "border-bottom-width", "border-left-width"],
  "border-style": ["border-top-style", "border-right-style", "border-bottom-style", "border-left-style"],
  "border-color": ["border-top-color", "border-right-color", "border-bottom-color", "border-left-color"],
  background: ["background-image", "background-position", "background-size",
    "background-repeat", "background-origin", "background-clip",
    "background-attachment", "background-color"],
  outline: ["outline-color", "outline-style", "outline-width"],
  animation: ["animation-name", "animation-duration", "animation-timing-function",
    "animation-delay", "animation-iteration-count", "animation-direction",
    "animation-fill-mode", "animation-play-state", "animation-composition"],
  transition: ["transition-property", "transition-duration", "transition-timing-function",
    "transition-delay", "transition-behavior"],
  flex: ["flex-grow", "flex-shrink", "flex-basis"],
  font: ["font-style", "font-variant", "font-weight", "font-stretch", "font-size",
    "line-height", "font-family"],
  gap: ["row-gap", "column-gap"],
  inset: ["top", "right", "bottom", "left"],
  overflow: ["overflow-x", "overflow-y"],
  "list-style": ["list-style-type", "list-style-position", "list-style-image"],
  "text-decoration": ["text-decoration-line", "text-decoration-style",
    "text-decoration-color", "text-decoration-thickness"],
  "place-items": ["align-items", "justify-items"],
  "place-content": ["align-content", "justify-content"],
  "place-self": ["align-self", "justify-self"],
};

const longhandSet = new Map();
function writesLonghands(prop) {
  if (!longhandSet.has(prop)) {
    const expanded = prop === "all" ? ["*"] : SHORTHAND_LONGHANDS[prop];
    longhandSet.set(prop, new Set(expanded ? expanded.map((x) => x.replace(/\|rtl$/, "")) : [prop]));
  }
  return longhandSet.get(prop);
}

export function sameCascadedProperty(a, b) {
  const A = writesLonghands(a);
  const B = writesLonghands(b);
  if (A.has("*") || B.has("*")) return true;
  for (const x of A) if (B.has(x)) return true;
  return false;
}

// ---- cascade ----------------------------------------------------------------

// Author origin only. For !important, earlier @layer wins (CSS Cascade 4);
// source order (later wins) never reverses. `opts.naive` models a comparator
// blind to sheet position — the failure mode the negative control must catch.
export function cmpCascade(a, b, opts = {}) {
  if (a.important !== b.important) return a.important ? 1 : -1;
  if (!opts.naive && a.layerRank !== b.layerRank) {
    if (a.important) return a.layerRank < b.layerRank ? 1 : -1;
    return a.layerRank > b.layerRank ? 1 : -1;
  }
  for (let k = 0; k < 3; k += 1) if (a.spec[k] !== b.spec[k]) return a.spec[k] > b.spec[k] ? 1 : -1;
  if (opts.naive) return 0;
  return a.src > b.src ? 1 : -1;
}

export function buildCascade(sheets) {
  const decls = [];
  sheets.forEach((sheet, sheetIdx) => {
    const layerRank = LAYER_RANK[sheet.layer] ?? 2;
    for (const d of sheet.decls) {
      d.selectors.forEach((sel, si) => {
        const spec = specificity(sel);
        if (sheet.scoped) spec[1] += 1;
        decls.push({
          ...d,
          selector: sel,
          sheetIdx,
          layerRank,
          spec,
          src: sheetIdx * 1_000_000 + d.line * 10 + si,
          id: `${d.file}:${d.line}#${si}`,
        });
      });
    }
  });
  return { sheets, decls };
}

const strongest = (list, opts) => list.reduce((best, c) => (cmpCascade(c, best, opts) > 0 ? c : best), list[0]);

// Pairwise over competitors (all of them, normal included — normals are the
// bulk of what an !important beats). Load-bearing iff some competitor the unit
// currently beats would, without the !important, beat the unit itself.
export function adjudicateOne(cascade, unit, opts = {}) {
  const variants = unit.selectors.map((sel) => ({
    selector: sel,
    spec: specificity(sel) ,
    important: true,
    layerRank: unit.layerRank,
    src: unit.src,
    file: unit.file,
    line: unit.line,
    sheetIdx: unit.sheetIdx,
    mediaKey: unit.mediaKey,
  }));
  const flips = [];
  const strongPool = [];
  let weakWitness = null;
  for (const v of variants) {
    const pool = cascade.decls.filter(
      (d) =>
        sameCascadedProperty(d.prop, unit.prop) &&
        !(d.file === unit.file && d.line === unit.line) &&
        overlapTier(v.selector, d.selector) !== "none",
    );
    for (const d of pool) {
      if (overlapTier(v.selector, d.selector) === "weak") {
        // A weak competitor can flip the pair on paper but names no element
        // both rules plausibly match; it blocks "provably inert", not the flip.
        if (cmpCascade(v, d, opts) > 0 && cmpCascade(d, { ...v, important: false }, opts) > 0 && !weakWitness) {
          weakWitness = d;
        }
        continue;
      }
      strongPool.push(d);
      if (cmpCascade(v, d, opts) > 0 && cmpCascade(d, { ...v, important: false }, opts) > 0) {
        flips.push({ competitor: d, via: v });
      }
    }
  }
  if (!strongPool.length) {
    return weakWitness
      ? {
          outcome: "UNRESOLVED",
          competitor: weakWitness.id,
          note: "only a weak-overlap competitor exists (no shared selector anchor)",
          laterFlip: false,
        }
      : { outcome: "UNRESOLVED", competitor: "none-found", note: "no competing declaration located", laterFlip: false };
  }
  const sameMedia = flips.filter((f) => f.competitor.mediaKey === unit.mediaKey);
  const pick = (list) => strongest(list.map((f) => f.competitor), opts);
  if (sameMedia.length) {
    const c = pick(sameMedia);
    const sameFile = c.file === unit.file;
    const earlier = c.sheetIdx < unit.sheetIdx;
    const outcome = sameFile ? "CONFLICTS_WITHIN_SHEET" : earlier ? "SUPPRESSES_EARLIER" : "SUPPRESSES_LATER";
    return {
      outcome,
      competitor: c.id,
      competitorSelector: c.selector,
      note: earlier
        ? "load-bearing: removal lets an earlier sheet win"
        : sameFile
          ? "removal lets a same-sheet rule win"
          : "removal lets a LATER sheet win — behavior changes today",
      laterFlip: !sameFile && !earlier,
      weakWitness: weakWitness ? weakWitness.id : null,
    };
  }
  if (flips.length) {
    const c = pick(flips);
    return { outcome: "UNRESOLVED", competitor: c.id, note: "flip needs a differing @media/@supports context", laterFlip: false };
  }
  const deadBy = strongPool.filter((d) => d.important && cmpCascade(d, { important: true, layerRank: unit.layerRank, spec: variants[0].spec, src: unit.src }, opts) > 0);
  if (deadBy.length) {
    return {
      outcome: "SUPPRESSES_LATER",
      competitor: strongest(deadBy, opts).id,
      note: "already loses to a stronger !important where both match",
      laterFlip: false,
      inert: true,
    };
  }
  return {
    outcome: "SUPPRESSES_LATER",
    competitor: "none-found",
    note: "removal changes no winner: this declaration wins without it too",
    laterFlip: false,
    inert: true,
  };
}

// ---- repo assembly ----------------------------------------------------------

function readImportOrder(relCss, baseRel) {
  const text = readFileSync(tauri(relCss), "utf8");
  const out = [];
  let line = 0;
  for (const rawLine of text.split("\n")) {
    line += 1;
    const m = /^@import\s+"\.\/([^"]+)"\s*(?:layer\((\w+)\))?/.exec(rawLine.trim());
    if (m) out.push({ name: m[1], layer: m[2] || "unlayered", line, rel: path.join(baseRel, m[1]) });
  }
  return out;
}

function walkVue(dir, out = []) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const p = path.join(dir, entry.name);
    if (entry.isDirectory()) walkVue(p, out);
    else if (entry.name.endsWith(".vue")) out.push(p);
  }
  return out;
}

export function buildRepoCascade() {
  const notes = [];
  const sheets = [];
  const add = (file, layer, text, opts = {}) => {
    if (/^@layer[^;(]*\{/m.test(text)) notes.push(`${file} contains an @layer block; layer attribution here keeps the sheet's own`);
    const { decls } = parseDeclarations("\n".repeat(opts.lineOffset || 0) + text, file);
    sheets.push({ file, layer, decls, scoped: Boolean(opts.scoped) });
  };
  const lineBefore = (text, index) => text.slice(0, index).split("\n").length - 1;

  const html = readFileSync(tauri("index.html"), "utf8");
  let n = 0;
  for (const m of html.matchAll(/<style>([\s\S]*?)<\/style>/g)) {
    add(`index.html<style#${n}>`, "unlayered", m[1], { lineOffset: lineBefore(html, m.index + m[0].indexOf(m[1])) });
    n += 1;
  }
  const legacy = readImportOrder(path.join("src", "styles", "legacy.css"), "src/styles");
  const design = readImportOrder(path.join("src", "design", "design.css"), "src/design");
  for (const imp of legacy.concat(design)) {
    try {
      add(`GUI/desktop-tauri/${imp.rel.replace(/\\/g, "/")}`, imp.layer, readFileSync(tauri(imp.rel), "utf8"));
    } catch {
      notes.push(`import target missing: ${imp.rel}`);
    }
  }
  add("GUI/desktop-tauri/src/ui/tooltip.css", "unlayered", readFileSync(tauri("src/ui/tooltip.css"), "utf8"));
  for (const p of walkVue(tauri("src"))) {
    const text = readFileSync(p, "utf8");
    for (const m of text.matchAll(/<style([^>]*)>([\s\S]*?)<\/style>/g)) {
      const rel = path.relative(repoRoot, p).replace(/\\/g, "/");
      add(`${rel}<style>`, "unlayered", m[2], {
        scoped: /scoped/.test(m[1]),
        lineOffset: lineBefore(text, m.index + m[0].indexOf(m[2])),
      });
    }
  }
  notes.push("vendor sheets unread (no node_modules here): katex.min.css, xterm.css, pdf_viewer.css");
  notes.push("NewAnswerLine.css and rich.css are imported by .vue files but absent from this checkout");
  return { sheets, notes, legacy, design };
}

// The sheets the lint charges for size are the sheets whose !important units it
// counts, so the scope is read from that declaration instead of copied here.
export function layeredSheets() {
  const rules = readFileSync(path.join(repoRoot, "xtask", "src", "lint", "rules.rs"), "utf8");
  const list = /const LAYERED_SHEETS: \[&str; \d+\] = \[([^\]]*)\]/.exec(rules)?.[1] ?? "";
  return [...list.matchAll(/"([^"]+)"/g)].map((m) => path.join("src", "styles", m[1]));
}

// Every counted occurrence in one linted sheet, mapped to its declaration when
// it is that declaration's effective trailing slot.
export function extractUnits(relFile) {
  const file = `GUI/desktop-tauri/${relFile.replace(/\\/g, "/")}`;
  const raw = readFileSync(tauri(relFile), "utf8");
  const { decls, stripped } = parseDeclarations(raw, file);
  const lines = new Lines(stripped);
  const byAt = new Map();
  for (const d of decls) for (const o of d.occurrences) byAt.set(o.at, { decl: d, trailing: o.trailing });
  const units = [];
  let seq = 0;
  for (const m of stripped.matchAll(IMPORTANT_RE)) {
    seq += 1;
    const hit = byAt.get(m.index);
    units.push({
      file,
      seq,
      line: hit ? hit.decl.line : lines.of(m.index),
      prop: hit ? hit.decl.prop : null,
      selectors: hit ? hit.decl.selectors : null,
      mediaKey: hit ? hit.decl.mediaKey : "",
      effective: Boolean(hit && hit.trailing),
      why: hit
        ? hit.trailing ? null : "occurrence is not the declaration's trailing !important slot"
        : "occurrence is outside a parsed declaration (string, keyframe step, at-rule, or unparsable line)",
    });
  }
  return { units, counted: countImportantUnits(raw), mapped: units.length };
}

export function runRepo(opts = {}) {
  const { sheets, notes, legacy, design } = buildRepoCascade();
  const cascade = buildCascade(sheets);
  const units = layeredSheets().flatMap((rel) => extractUnits(rel).units);
  const rows = [];
  for (const unit of units) {
    if (!unit.effective) {
      rows.push({
        file: unit.file,
        line: unit.line,
        selector: unit.selectors ? unit.selectors.join(", ") : "(outside a declaration)",
        prop: unit.prop || "(not a declaration)",
        outcome: "UNRESOLVED",
        competitor: "none-found",
        note: unit.why,
        laterFlip: false,
      });
      continue;
    }
    const sheetIdx = sheets.findIndex((s) => s.file === unit.file);
    const row = adjudicateOne(cascade, {
      file: unit.file,
      line: unit.line,
      sheetIdx,
      layerRank: LAYER_RANK[sheets[sheetIdx].layer],
      selectors: unit.selectors,
      mediaKey: unit.mediaKey,
      prop: unit.prop,
      src: sheetIdx * 1_000_000 + unit.line * 10,
    }, opts);
    rows.push({
      file: unit.file,
      line: unit.line,
      selector: unit.selectors.join(", "),
      prop: unit.prop,
      ...row,
    });
  }
  return { rows, notes, sheets, legacy, design };
}

function main() {
  const { rows, notes, sheets, legacy, design } = runRepo();
  const counts = {};
  for (const r of rows) counts[r.outcome] = (counts[r.outcome] || 0) + 1;
  console.log(`cascade sheets mounted: ${sheets.length} (legacy imports ${legacy.length}, design imports ${design.length})`);
  legacy.forEach((s, i) => console.log(`  legacy[${i}] ${s.layer} ${s.name} @legacy.css:${s.line}`));
  design.forEach((s, i) => console.log(`  design[${i}] ${s.layer} ${s.name} @design.css:${s.line}`));
  console.log("---- units ----");
  for (const r of rows) {
    console.log(`${r.file}:${r.line} | ${r.prop} | ${(r.selector || "?").slice(0, 70)} | ${r.outcome} | ${r.competitor} | ${r.note || ""}`);
  }
  console.log("---- summary ----");
  console.log(JSON.stringify(counts));
  console.log(`units: ${rows.length}; later-sheet flips: ${rows.filter((r) => r.laterFlip).length}; provably removable (inert): ${rows.filter((r) => r.inert).length}`);
  for (const note of notes) console.log(`note: ${note}`);
  if (rows.length > recordedImportant()) {
    console.error(`gate: unit count exceeds the lint's css-important=${recordedImportant()}; refusing to report`);
    process.exitCode = 1;
  } else if (rows.length < recordedImportant()) {
    console.log(`note: ${recordedImportant() - rows.length} units below the recorded ceiling; the lint lowers it with --update`);
  }
}

// The budget the xtask lint records, so this harness tracks the debt instead of
// a number frozen at the pass that wrote it.
function recordedImportant() {
  const text = readFileSync(path.join(repoRoot, "xtask", "lint-baseline.json"), "utf8");
  return Number(/"css-important":\s*(\d+)/.exec(text)?.[1] ?? -1);
}

if (process.argv[1] && path.resolve(process.argv[1]) === path.resolve(fileURLToPath(import.meta.url))) main();
