#!/usr/bin/env node
/**
 * build-host.mjs — compile the Rust Studio host and place it where the Tauri
 * shell spawns it.
 *
 * The shell (src-tauri/src/layout.rs) resolves the sidecar as
 * `bin/reasonix-studio-host[.exe]`: next to the Tauri manifest in dev, and in
 * the packaged resources otherwise. This script builds the kernel-workspace
 * crate `apps/reasonix-studio-host` in release and copies its binary to that
 * `bin/` directory. No Go toolchain is involved.
 *
 * Failures are fatal on purpose: a cargo build failure or a missing artifact
 * exits non-zero, so the `pnpm host && pnpm build` hook stops before the UI
 * comes up instead of launching a shell that would talk to nothing.
 *
 * Usage:
 *   node tools/build-host.mjs
 *
 * Exit code: cargo's status on build failure; 1 on a missing or unwritable
 * artifact; 0 once the binary has been copied into src-tauri/bin/.
 */

import { spawnSync } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync, statSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const desktopDir = resolve(here, "..");
const repoRoot = resolve(desktopDir, "..");
const manifest = join(repoRoot, "apps", "reasonix-studio-host", "Cargo.toml");

const binName = process.platform === "win32"
  ? "reasonix-studio-host.exe"
  : "reasonix-studio-host";
const destDir = join(desktopDir, "src-tauri", "bin");
const dest = join(destDir, binName);

// Cargo resolves the target directory from CARGO_TARGET_DIR, otherwise the
// workspace root's `target/`; mirror that resolution here.
const targetDir = process.env.CARGO_TARGET_DIR || join(repoRoot, "target");
const built = join(targetDir, "release", binName);

function fail(message) {
  console.error(`host: ${message}`);
  process.exit(1);
}

if (!existsSync(manifest)) {
  fail(`kernel host crate not found at ${manifest}`);
}

const build = spawnSync(
  "cargo",
  ["build", "--release", "--manifest-path", manifest],
  { stdio: "inherit" },
);
if (build.error) {
  fail(`could not run cargo: ${build.error.message}`);
}
if (build.status !== 0) {
  process.exit(build.status ?? 1);
}

if (!existsSync(built) || !statSync(built).isFile()) {
  fail(`cargo reported success but ${built} is missing`);
}

mkdirSync(destDir, { recursive: true });
copyFileSync(built, dest);
console.log(`host: ${binName} -> ${dest}`);
