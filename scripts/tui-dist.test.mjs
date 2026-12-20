import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, existsSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import { msysPath } from "./msys-path.mjs";

const script = path.join(path.dirname(fileURLToPath(import.meta.url)), "tui-dist.py");
const check = path.join(path.dirname(script), "check-tui-archive.py");
const repoRoot = path.join(path.dirname(script), "..");
const posix = msysPath;
// A Windows `unzip` is a native Info-ZIP: it reads only the Windows path form and ends
// its zipinfo lines with CRLF, while the MSYS `tar` beside it wants the POSIX form.
const listing = (archive) =>
  (archive.endsWith(".zip")
    ? execFileSync("unzip", ["-Z1", archive], { encoding: "utf8" })
    : execFileSync("tar", ["tzf", posix(archive)], { encoding: "utf8" })).replace(/\r\n/g, "\n");
const V = "1.0.0-alpha.1";
const TARGETS = new Map([["x86_64-pc-windows-msvc", "zip"], ["x86_64-unknown-linux-gnu", "tar.gz"]]);
// The two names tui-dist.py emits, and which one a caller sees: the archive stem
// is what release-tui.yml globs, the binary is what sits at the archive root.
const stem = (target, ext) => `RikkaTUI-${V}-${target}.${ext}`;
const binary = (target) => (target.includes("windows") ? "rikka-tui.exe" : "rikka-tui");
// A built tree as the release job leaves it: binaries under each cargo target dir,
// `profiles` only under the adapter's source, npm adapter output installed.
// The cargo output keeps the crate's name `agent-tui`; the archive does not.
const SOURCE = ["TUI/rikka/LICENSE", "TUI/rikka/THIRD_PARTY_LICENSES.md", "TUI/rikka/startup.toml",
  "docs/TUI_QUICKSTART.md",
  "TUI/rikka/adapters/acp2rsjp/profiles/default.json", "TUI/rikka/adapters/opencode-adapter/package.json",
  "TUI/rikka/adapters/opencode-adapter/dist/main.js", "TUI/rikka/adapters/opencode-adapter/node_modules/p/index.js"];
const built = (t, e) => [`TUI/rikka/target/${t}/release/agent-tui${e}`, `TUI/rikka/adapters/acp2rsjp/target/${t}/release/acp2rsjp${e}`,
  `TUI/rikka/adapters/reasonix-adapter/target/${t}/release/reasonix-adapter${e}`];

test("tui-dist packages both release targets with the names and sidecar the workflow checks", () => {
  const root = mkdtempSync(path.join(tmpdir(), "tui-dist-")), out = path.join(root, "dist");
  try {
    for (const rel of [...SOURCE, ...[...TARGETS].flatMap(([t, x]) => built(t, x === "zip" ? ".exe" : ""))]) {
      const f = path.join(root, rel); mkdirSync(path.dirname(f), { recursive: true }); writeFileSync(f, "x");
    }
    for (const [target, ext] of TARGETS) {
      const run = spawnSync("python3", [script, "--target", target, "--version", V, "--out", out], { cwd: root, encoding: "utf8" });
      assert.equal(run.status, 0, `${target}: ${run.stderr}`);
      const name = stem(target, ext);
      const written = path.join(out, name);
      assert.ok(existsSync(written), `tui-dist wrote no ${name}; dist holds ${readdirSync(out).join(" ")}`);
      assert.ok(readFileSync(written).length > 0, name);
      assert.match(readFileSync(path.join(out, `${name}.sha256`), "utf8"), new RegExp(`^[0-9a-f]{64} {2}${name}\\n$`));
    }
  } finally { rmSync(root, { recursive: true, force: true }); }
});

// The release page is not where a user reads the instructions: they have the
// archive. The usage file must sit at its root beside the binary, and it must be
// the staged copy rather than anything pulled out of the imported tree.
test("both archives carry the usage file at their root", () => {
  const root = mkdtempSync(path.join(tmpdir(), "tui-dist-usage-")), out = path.join(root, "dist");
  try {
    for (const rel of [...SOURCE, ...[...TARGETS].flatMap(([t, x]) => built(t, x === "zip" ? ".exe" : ""))]) {
      const f = path.join(root, rel); mkdirSync(path.dirname(f), { recursive: true }); writeFileSync(f, "x");
    }
    // Distinct content per input, so a listing hit says which file was staged.
    writeFileSync(path.join(root, "docs/TUI_QUICKSTART.md"), "canonical usage\n");
    const decoy = path.join(root, "TUI/rikka/docs/TUI_QUICKSTART.md");
    mkdirSync(path.dirname(decoy), { recursive: true }); writeFileSync(decoy, "decoy from the mirrored tree\n");
    for (const [target, ext] of TARGETS) {
      const run = spawnSync("python3", [script, "--target", target, "--version", V, "--out", out], { cwd: root, encoding: "utf8" });
      assert.equal(run.status, 0, `${target}: ${run.stderr}`);
      const archive = path.join(out, stem(target, ext));
      const names = listing(archive).split("\n").filter(Boolean).map((n) => n.replace(/\/$/, ""));
      assert.ok(names.includes("TUI_QUICKSTART.md"), `${target}: root holds ${names.join(" ")}`);
      assert.ok(names.includes(binary(target)), `${target}: root holds no ${binary(target)}: ${names.join(" ")}`);
      assert.ok(!names.includes(target.includes("windows") ? "agent-tui.exe" : "agent-tui"),
        `${target}: the crate's build name shipped instead of the product's`);
      assert.ok(!names.some((n) => n.startsWith("TUI/")), `${target}: no mirrored-tree path leaked in`);
    }
    // The repo's own copy is what CI stages, and it has to document launching.
    assert.match(readFileSync(path.join(repoRoot, "docs/TUI_QUICKSTART.md"), "utf8"), /--kernel/);
  } finally { rmSync(root, { recursive: true, force: true }); }
});

// The workflow hands both archives to this checker; a mismatch between what
// tui-dist.py stages and what check-tui-archive.py demands is a red release leg, so
// it is caught here instead. Python reads any path form, so no cygpath here.
test("the archive-content checker passes on what tui-dist actually writes", () => {
  const root = mkdtempSync(path.join(tmpdir(), "tui-dist-check-")), out = path.join(root, "dist");
  try {
    for (const rel of [...SOURCE, ...[...TARGETS].flatMap(([t, x]) => built(t, x === "zip" ? ".exe" : ""))]) {
      const f = path.join(root, rel); mkdirSync(path.dirname(f), { recursive: true }); writeFileSync(f, "x");
    }
    for (const [target, ext] of TARGETS) {
      const fam = target.includes("windows") ? "windows" : "linux";
      assert.equal(spawnSync("python3", [script, "--target", target, "--version", V, "--out", "dist"], { cwd: root, encoding: "utf8" }).status, 0, `${fam}: staging`);
      const good = spawnSync("python3", [check, `dist/${stem(target, ext)}`, fam], { cwd: root, encoding: "utf8" });
      assert.equal(good.status, 0, `${fam}: ${good.stderr}`);
      // The other family's names must not pass: an exe-only expectation would hide
      // a target mix-up in the matrix.
      const wrong = spawnSync("python3", [check, `dist/${stem(target, ext)}`, fam === "windows" ? "linux" : "windows"], { cwd: root, encoding: "utf8" });
      assert.notEqual(wrong.status, 0, `${fam}: accepted the other family's layout`);
    }
  } finally { rmSync(root, { recursive: true, force: true }); }
});

// A missing usage file is a hard failure like any other input: an archive whose
// README is absent claims a release the user cannot work out how to run.
test("tui-dist refuses to package without the usage file", () => {
  const root = mkdtempSync(path.join(tmpdir(), "tui-dist-nodoc-")), out = path.join(root, "dist");
  try {
    for (const rel of [...SOURCE.filter((r) => r !== "docs/TUI_QUICKSTART.md"),
      ...built("x86_64-pc-windows-msvc", ".exe")]) {
      const f = path.join(root, rel); mkdirSync(path.dirname(f), { recursive: true }); writeFileSync(f, "x");
    }
    const run = spawnSync("python3", [script, "--target", "x86_64-pc-windows-msvc", "--version", V, "--out", out], { cwd: root, encoding: "utf8" });
    assert.notEqual(run.status, 0);
    assert.match(run.stderr, /missing build input: .*TUI_QUICKSTART\.md/);
  } finally { rmSync(root, { recursive: true, force: true }); }
});
