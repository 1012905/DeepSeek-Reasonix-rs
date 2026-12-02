#!/usr/bin/env node
/**
 * compare-css-rules.mjs — structural CSS rule-set comparator.
 *
 * Parses stylesheets (or built CSS bundles) into a normalized rule tree and
 * compares selector sets and declaration sequences. Whitespace, line breaks
 * and comment placement are ignored: this proves a change is a pure
 * reformatting (selector-list reflow, declaration line-break collapse)
 * without touching cascade semantics.
 *
 * Usage:
 *   node tools/compare-css-rules.mjs <fileA> <fileB> [--json]
 *   node tools/compare-css-rules.mjs <dirA> <dirB> [--only a.css b.css] [--json]
 *
 * Directory mode matches files by basename; --only restricts the comparison
 * to the listed basenames. Each mismatch reports a rule fingerprint plus the
 * 1-based source line on each side, so a diff can be located without reading
 * the whole file:
 *
 *   [app.css] L1904 vs R1904 fp=".pane[data-intake] .compose#d1"
 *     declarations differ
 *
 * Exit code: 0 if every compared rule set matches, 1 otherwise.
 */

import { readdirSync, readFileSync, statSync } from "node:fs";
import { argv, exit } from "node:process";
import { join } from "node:path";

/** Collapse every run of whitespace to a single space and trim. */
function norm(text) {
  return text.replace(/\s+/g, " ").trim();
}

/** Strip CSS comments (they carry no cascade semantics). */
function stripComments(css) {
  return css.replace(/\/\*[\s\S]*?\*\//g, "");
}

/** Split a selector list on top-level commas (ignore commas inside parens). */
function splitSelectorList(list) {
  const parts = [];
  let depth = 0;
  let current = "";
  for (const ch of list) {
    if (ch === "(") depth += 1;
    if (ch === ")") depth -= 1;
    if (ch === "," && depth === 0) {
      parts.push(current);
      current = "";
    } else {
      current += ch;
    }
  }
  parts.push(current);
  return parts.map((p) => norm(p)).filter(Boolean);
}

/** Parse a declaration block body into ordered `{ prop, value }` records. */
function parseDecls(body) {
  const decls = [];
  let depth = 0;
  let current = "";
  const flush = () => {
    const text = current.trim();
    if (!text) return;
    const colon = text.indexOf(":");
    if (colon === -1) {
      // Malformed or at-rule remnant; keep verbatim so the diff surfaces it.
      decls.push({ prop: text, value: "" });
      return;
    }
    decls.push({
      prop: norm(text.slice(0, colon)),
      value: norm(text.slice(colon + 1)),
    });
  };
  for (const ch of body) {
    if (ch === "(" || ch === "[") depth += 1;
    if (ch === ")" || ch === "]") depth -= 1;
    if (ch === ";" && depth === 0) {
      flush();
      current = "";
    } else {
      current += ch;
    }
  }
  flush();
  return decls;
}

/**
 * Parse a CSS substring into a node list. Source line numbers are retained
 * for mismatch reporting.
 *
 * Node shapes:
 *   { kind: "rule", selectors: string[], decls: {prop,value}[], line, fp }
 *   { kind: "at", prelude: string, line, children: node[] }
 */
function parseNodes(css, baseLine = 0) {
  const nodes = [];
  let i = 0;
  const n = css.length;
  let line = baseLine + 1;

  const advance = (count) => {
    for (let k = 0; k < count; k += 1) {
      if (css[i + k] === "\n") line += 1;
    }
    i += count;
  };

  while (i < n) {
    while (i < n && /\s/.test(css[i])) {
      if (css[i] === "\n") line += 1;
      i += 1;
    }
    if (i >= n) break;

    let head = "";
    while (i < n && css[i] !== "{" && css[i] !== ";" && css[i] !== "}") {
      head += css[i];
      i += 1;
    }
    if (i >= n) break;

    const ch = css[i];
    if (ch === "}") {
      i += 1;
      break;
    }
    if (ch === ";") {
      i += 1;
      continue;
    }

    // ch === "{": balance the brace to find the matching close.
    const headerLine = line;
    let depth = 1;
    let j = i + 1;
    let bodyLines = 0;
    while (j < n && depth > 0) {
      if (css[j] === "{") depth += 1;
      else if (css[j] === "}") depth -= 1;
      if (css[j] === "\n") bodyLines += 1;
      j += 1;
    }
    const body = css.slice(i + 1, j - 1);
    advance(j - i);

    const prelude = norm(head);
    if (prelude.startsWith("@")) {
      nodes.push({
        kind: "at",
        prelude,
        line: headerLine,
        children: parseNodes(body, headerLine + bodyLines - 1),
      });
    } else {
      const selectors = splitSelectorList(prelude);
      const decls = parseDecls(body);
      nodes.push({
        kind: "rule",
        selectors,
        decls,
        line: headerLine,
        fp: `${selectors.join("|")}#d${decls.length}`,
      });
    }
  }
  return nodes;
}

/** Load and parse one stylesheet file. */
function load(file) {
  const raw = readFileSync(file, "utf8");
  return parseNodes(stripComments(raw));
}

/** Deep-equality comparison; appends structured mismatch records to `out`. */
function diff(a, b, scope, out) {
  if (a.length !== b.length) {
    const al = a[0]?.line ?? 1;
    const bl = b[0]?.line ?? 1;
    out.push({
      scope,
      leftLine: al,
      rightLine: bl,
      fp: `#rules ${a.length} !== ${b.length}`,
      detail: `node count ${a.length} !== ${b.length}`,
    });
    return;
  }
  for (let k = 0; k < a.length; k += 1) {
    const pa = a[k];
    const pb = b[k];
    if (pa.kind !== pb.kind) {
      out.push({
        scope,
        leftLine: pa.line,
        rightLine: pb.line,
        fp: `${pa.kind} !== ${pb.kind}`,
        detail: `node kind ${pa.kind} !== ${pb.kind}`,
      });
      continue;
    }
    if (pa.kind === "at") {
      if (pa.prelude !== pb.prelude) {
        out.push({
          scope,
          leftLine: pa.line,
          rightLine: pb.line,
          fp: pa.prelude,
          detail: `prelude "${pa.prelude}" !== "${pb.prelude}"`,
        });
      }
      diff(pa.children, pb.children, scope, out);
    } else {
      const selEq = JSON.stringify(pa.selectors) === JSON.stringify(pb.selectors);
      const declEq = JSON.stringify(pa.decls) === JSON.stringify(pb.decls);
      if (!selEq || !declEq) {
        out.push({
          scope,
          leftLine: pa.line,
          rightLine: pb.line,
          fp: pa.fp,
          detail: [
            selEq ? null : `selectors ${JSON.stringify(pa.selectors)} !== ${JSON.stringify(pb.selectors)}`,
            declEq ? null : "declarations differ",
          ].filter(Boolean).join("; "),
        });
      }
    }
  }
}

/** Compare one file pair; returns mismatch records. */
function comparePair(fileA, fileB, scope) {
  const out = [];
  diff(load(fileA), load(fileB), scope, out);
  return out;
}

/** Resolve the --only basename list from argv. */
function parseArgs() {
  const rest = [];
  const only = [];
  let json = false;
  for (let k = 2; k < argv.length; k += 1) {
    const arg = argv[k];
    if (arg === "--json") json = true;
    else if (arg === "--only") {
      k += 1;
      while (k < argv.length && !argv[k].startsWith("--")) {
        only.push(argv[k]);
        k += 1;
      }
      k -= 1;
    } else rest.push(arg);
  }
  return { rest, only, json };
}

function main() {
  const { rest, only, json } = parseArgs();
  if (rest.length !== 2) {
    console.error("usage: compare-css-rules.mjs <fileA|dirA> <fileB|dirB> [--only a.css b.css] [--json]");
    exit(2);
  }
  const [pathA, pathB] = rest;

  const pairs = [];
  if (statSync(pathA).isDirectory() && statSync(pathB).isDirectory()) {
    const filesA = readdirSync(pathA).filter((f) => statSync(join(pathA, f)).isFile());
    const wanted = only.length > 0 ? only : filesA;
    for (const base of wanted) {
      if (readdirSync(pathB).includes(base)) pairs.push([join(pathA, base), join(pathB, base), base]);
    }
  } else {
    pairs.push([pathA, pathB, only[0] ?? pathA]);
  }

  const all = [];
  for (const [a, b, scope] of pairs) all.push(...comparePair(a, b, scope));

  if (json) {
    console.log(JSON.stringify({ match: all.length === 0, pairs: pairs.length, mismatches: all }, null, 2));
  } else if (all.length === 0) {
    console.log(`match: ${pairs.length} pair(s) have identical rule sets`);
  } else {
    console.log(`mismatch: ${all.length} difference(s) across ${pairs.length} pair(s)`);
    for (const m of all.slice(0, 80)) {
      console.log(`  [${m.scope}] L${m.leftLine} vs R${m.rightLine} fp=${m.fp}`);
      console.log(`    ${m.detail}`);
    }
  }
  exit(all.length === 0 ? 0 : 1);
}

main();
