import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

const script = path.join(path.dirname(fileURLToPath(import.meta.url)), "tui-dist.py");
const V = "1.0.0-alpha.1";
// The exact archive stems release-tui.yml globs for, plus its sidecar.
const TARGETS = new Map([["x86_64-pc-windows-msvc", "zip"], ["x86_64-unknown-linux-gnu", "tar.gz"]]);
// A built tree as the release job leaves it: binaries under each cargo target dir,
// `profiles` only under the adapter's source, npm adapter output installed.
const SOURCE = ["tui/rikka/LICENSE", "tui/rikka/THIRD_PARTY_LICENSES.md", "tui/rikka/startup.toml",
  "tui/rikka/adapters/acp2rsjp/profiles/default.json", "tui/rikka/adapters/opencode-adapter/package.json",
  "tui/rikka/adapters/opencode-adapter/dist/main.js", "tui/rikka/adapters/opencode-adapter/node_modules/p/index.js"];
const built = (t, e) => [`tui/rikka/target/${t}/release/agent-tui${e}`, `tui/rikka/adapters/acp2rsjp/target/${t}/release/acp2rsjp${e}`,
  `tui/rikka/adapters/reasonix-adapter/target/${t}/release/reasonix-adapter${e}`];

test("tui-dist packages both release targets with the names and sidecar the workflow checks", () => {
  const root = mkdtempSync(path.join(tmpdir(), "tui-dist-")), out = path.join(root, "dist");
  try {
    for (const rel of [...SOURCE, ...[...TARGETS].flatMap(([t, x]) => built(t, x === "zip" ? ".exe" : ""))]) {
      const f = path.join(root, rel); mkdirSync(path.dirname(f), { recursive: true }); writeFileSync(f, "x");
    }
    for (const [target, ext] of TARGETS) {
      const run = spawnSync("python3", [script, "--target", target, "--version", V, "--out", out], { cwd: root, encoding: "utf8" });
      assert.equal(run.status, 0, `${target}: ${run.stderr}`);
      const name = `ReasonixTUI-${V}-${target}.${ext}`;
      assert.ok(readFileSync(path.join(out, name)).length > 0, name);
      assert.match(readFileSync(path.join(out, `${name}.sha256`), "utf8"), new RegExp(`^[0-9a-f]{64} {2}${name}\\n$`));
    }
  } finally { rmSync(root, { recursive: true, force: true }); }
});
