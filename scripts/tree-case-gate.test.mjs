// A path literal is load-bearing when a program opens it. This host has
// core.ignorecase=true, so fs.existsSync("core/...") answers yes after the index
// says "Core/..." — the break only shows on a case-sensitive runner. This suite
// asks the index instead: git ls-files is what a fresh Linux checkout matches.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("..", import.meta.url));

const tracked = execFileSync("git", ["ls-files"], { cwd: root, maxBuffer: 64e6, encoding: "utf8" })
  .split("\n")
  .filter(Boolean);

// Files whose path strings are handed to a program: CI, build manifests, the
// scripts that run in them, and the sources that open a path at runtime.
// Markdown prose is deliberately not in this set (frozen history keeps its case).
const RUNNABLE = [
  /\.(mjs|cjs|js)$/,
  /\.(ts|tsx|vue)$/,
  /\.rs$/,
  /\.(sh|ps1)$/,
  /\.(toml|ya?ml)$/,
  /\.(json|jsonc)$/,
  /^\.github\//,
  /^(Makefile|Dockerfile)$/,
  /(^|\/)\.(gitignore|editorconfig)$/,
];
// The mirrored terminal tree is imported, not authored here, and the repo has no
// standing to rewrite it (see .github/codeql/codeql-config.yml, xtask lint).
const MIRROR = /^TUI\/rikka\//;
const skip = /node_modules|package-lock|pnpm-lock|Cargo\.lock|^target\//;
const runnable = (rel) => !MIRROR.test(rel) && RUNNABLE.some((re) => re.test(rel));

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

// Quoted text rather than a resolved path, kept lowercase on purpose. Exempted by
// line, never by file, so a new literal in the same file is still a finding. Each
// entry is re-checked below, so a stale exemption cannot quietly widen the hole.
const PROSE = [
  {
    file: "scripts/markdown-refs.test.mjs",
    lines: [52, 53, 68, 69],
    why: "input fixture quoting a frozen docs/parity/LEDGER.md row; markdownRefs parses #n refs and never opens the path",
  },
  {
    file: "scripts/security-report.test.mjs",
    lines: [293, 295],
    why: "wrong-case inputs whose whole job is to prove resolveTracked folds case, which is what keeps the desktop legs applicable on a renamed tree",
  },
  {
    file: "scripts/security-report.test.mjs",
    lines: [297, 298],
    why: "a synthetic index-entry list standing for a tree that never renamed, not a repo path; it proves the fold answers with the index's own casing",
  },
  {
    file: "xtask/src/lint/rules.rs",
    lines: [1230],
    why: "/// prose quoting a `test -e` probe to explain the NTFS case-fold that makes the filesystem an unusable oracle; a doc comment is never opened",
  },
  {
    file: "xtask/src/lint/rules.rs",
    lines: [1356],
    why: "the wrong-case input of the #461 regression test; its whole job is to be flagged by dead_line_ref_findings, which parses it against a synthetic tracked set and never opens it",
  },
];
const exempt = (hit) => PROSE.some((p) => p.file === hit.rel && p.lines.includes(hit.at));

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
  assert.ok(scanned > 1200, `only ${scanned} runnable files were read; the pattern set is too narrow`);
});

// The extension is the point: these are opened by a program, and each one sat
// outside the old pattern set. Narrowing RUNNABLE, or widening MIRROR past the
// mirrored tree, fails here rather than quietly shrinking what is proven.
test("the runnable universe holds the files that actually open a path", () => {
  for (const rel of [
    ".github/workflows/release-studio-tauri.yml",
    "Core/crates/state/scripts/measure_jsonl_load.ps1",
    "GUI/desktop-tauri/package.json",
    "GUI/desktop-tauri/src-tauri/tauri.conf.json",
    "GUI/desktop-tauri/tools/build-host.mjs",
    "Makefile",
    "npm/build.mjs",
    "xtask/src/release.rs",
  ]) {
    assert.ok(runnable(rel), `${rel} opens a path but is not in the scanned universe`);
    assert.ok(tracked.includes(rel), `${rel} is scanned but not tracked`);
  }
});

// Pins the resolution rules, not just their output: with the join removed, every
// relative literal below resolves to nothing and the suite stays green.
// The fixtures are concatenated, because a literal lowercase path written here
// would itself be a finding the suite would have to exempt.
test("a relative literal is joined against the file's own directory", () => {
  const low = { gui: "gui", core: "core" };
  const fromScripts = `const p = "../${low.gui}/desktop-tauri/package.json";`;
  assert.deepEqual(
    unresolved("scripts/ci-automation.test.mjs", fromScripts).map((h) => h.token),
    [`${low.gui}/desktop-tauri/package.json`],
    "a ../ path from scripts/ must resolve into the tree before it is judged",
  );
  const fromRunner = `join(root, "../../../${low.core}/crates/cli")`;
  assert.deepEqual(
    unresolved("GUI/desktop-tauri/tools/build-host.mjs", fromRunner).map((h) => h.token),
    [`${low.core}/crates/cli`],
    "a deep ../ path from a nested runner must resolve into the tree",
  );
  assert.deepEqual(unresolved("Makefile", `rm -rf ../${low.core}/target`), [], "a path leaving the repo is not ours to judge");
  assert.deepEqual(unresolved("GUI/desktop-tauri/package.json", '"../GUI/desktop-tauri/dist"'), []);
});

test("every path literal in a runnable file resolves at the case the index carries", () => {
  const broken = findings
    .filter((hit) => !exempt(hit))
    .map((hit) => `${hit.rel}:${hit.at} -> ${hit.token} (index has ${(hit.token.match(/^[a-z]+/)[0] || "").toUpperCase()}/...)`);
  assert.deepEqual(
    broken,
    [],
    `these paths are opened by a program but are not in the index at this case:\n${broken.join("\n")}`,
  );
});

test("a quoted-prose exemption is deleted once it stops being used", () => {
  assert.ok(tracked.length > 1000, "git ls-files returned nothing to check against");
  for (const prose of PROSE) {
    for (const at of prose.lines) {
      assert.ok(
        findings.some((hit) => hit.rel === prose.file && hit.at === at),
        `${prose.file}:${at} no longer holds a lowercase path literal, so drop that exemption (${prose.why})`,
      );
    }
    assert.ok(tracked.includes(prose.file), `${prose.file} named by an exemption is not in the index`);
  }
});
