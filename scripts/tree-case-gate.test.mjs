// A path literal is load-bearing when a program opens it. This host has
// core.ignorecase=true, so fs.existsSync("core/...") answers yes after the index
// says "Core/..." — the break only shows on a case-sensitive runner. This suite
// asks the index instead: git ls-files is what a fresh Linux checkout matches.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { existsSync, readFileSync } from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("..", import.meta.url));

const tracked = execFileSync("git", ["ls-files"], { cwd: root, maxBuffer: 64e6, encoding: "utf8" })
  .split("\n")
  .filter(Boolean);

// Files whose path strings are handed to a program: CI, build manifests, the
// scripts that run in them. Markdown prose is deliberately not in this set.
const RUNNABLE = [
  /^scripts\/.*\.mjs$/,
  /^scripts\/.*\.sh$/,
  /^\.github\/workflows\/.*\.ya?ml$/,
  /^\.github\/actions\//,
  /^\.github\/.*\.ya?ml$/,
  /^\.github\/CODEOWNERS$/,
  /(^|\/)Cargo\.toml$/,
  /^(rust-toolchain|deny|clippy|rustfmt)\.toml$/,
  /(^|\/)\.gitignore$/,
  /^(Makefile|Dockerfile)$/,
  /^xtask\/src\/.*\.rs$/,
  /^docs\/.*\.sh$/,
  /\.(json|jsonc)$/,
];
const skip = /node_modules|package-lock|pnpm-lock|Cargo\.lock|^target\//;
const runnable = (rel) => RUNNABLE.some((re) => re.test(rel));

// The product trees, so a nested directory of the same name (src/core/,
// chat-core/) is not mistaken for one: a reference must start a path.
const TOKEN = /(?<![\w/.-])(?:(?:\.\.|\.)\/)*(core|gui|tui)\/[A-Za-z0-9_.\-*/{}$]*/g;

const dirs = new Set();
for (const file of tracked) {
  let up = path.posix.dirname(file);
  while (up && up !== ".") {
    dirs.add(up);
    up = path.posix.dirname(up);
  }
}
const inIndex = (rel) => tracked.includes(rel.replace(/\/$/, "")) || dirs.has(rel.replace(/\/$/, ""));

// Quoted text rather than a resolved path, kept lowercase on purpose. Each entry
// is re-checked below so a stale exemption cannot quietly widen the hole.
const PROSE = [
  {
    file: "scripts/markdown-refs.test.mjs",
    why: "input fixture quoting a frozen docs/parity/LEDGER.md row; markdownRefs parses #n refs and never opens the path",
  },
];

function unresolved(rel, line) {
  // `\/` and `\.` appear when a path is written as a JS regex assertion; without
  // unescaping them the token stops at the first escape and hides the literal.
  const probe = line.replace(/\\([/.])/g, "$1");
  const found = probe.match(TOKEN);
  if (!found) return [];
  const out = [];
  for (const raw of new Set(found)) {
    let token = raw;
    const dollar = token.indexOf("$");
    if (dollar > 0) token = token.slice(0, dollar);
    const brace = token.indexOf("{");
    if (brace >= 0) token = token.slice(0, brace);
    token = token.replace(/[.,;:)\]"'`]+$/, "").replace(/\/$/, "");
    if (token.startsWith("./")) token = token.slice(2);
    let resolved = token.includes("../") ? path.posix.join(path.posix.dirname(rel), token) : token;
    if (resolved.startsWith("../") || resolved.startsWith("/")) continue;
    if (!/^(core|gui|tui)\//.test(resolved) || inIndex(resolved)) continue;
    out.push({ rel, line, token: resolved });
  }
  return out;
}

const findings = [];
let scanned = 0;
for (const rel of tracked) {
  if (skip.test(rel) || !runnable(rel)) continue;
  scanned++;
  const text = readFileSync(path.join(root, rel), "utf8");
  text.split(/\r?\n/).forEach((line, i) => {
    for (const hit of unresolved(rel, line)) findings.push({ ...hit, at: i + 1 });
  });
}

test("the gate reads a universe of runnable files, not the whole tree", () => {
  assert.ok(scanned > 200, `only ${scanned} runnable files were read; the pattern set is too narrow`);
});

test("every path literal in a runnable file resolves at the case the index carries", () => {
  const broken = findings
    .filter((hit) => !PROSE.some((p) => p.file === hit.rel))
    .map((hit) => `${hit.rel}:${hit.at} -> ${hit.token} (index has ${(hit.token.match(/^[a-z]+/)[0] || "").toUpperCase()}/...)`);
  assert.deepEqual(
    broken,
    [],
    `these paths are opened by a program but are not in the index at this case:\n${broken.join("\n")}`,
  );
});

test("a quoted-prose exemption is deleted once it stops being used", () => {
  for (const prose of PROSE) {
    assert.ok(
      findings.some((hit) => hit.rel === prose.file),
      `${prose.file} no longer holds a lowercase path literal, so drop its exemption (${prose.why})`,
    );
    assert.ok(existsSync(path.join(root, prose.file)), `${prose.file} named by an exemption is not in the tree`);
  }
});
