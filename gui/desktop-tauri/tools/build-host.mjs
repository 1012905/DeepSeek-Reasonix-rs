#!/usr/bin/env node
/**
 * build-host.mjs — compile the Rust Studio host and CLI, and place them where
 * the Tauri shell / bootstrap expect them.
 *
 * The shell (src-tauri/src/layout.rs) resolves the sidecar as
 * `bin/reasonix-studio-host[.exe]`: next to the Tauri manifest in dev, and in
 * the packaged resources otherwise. The migration bootstrap locates the import
 * CLI as `bin/reasonix-rs[.exe]` beside the installed target; shipping it in the
 * same `bin/` resource folder keeps the import self-contained in the bundle.
 * This script builds the kernel-workspace crates in release and copies their
 * binaries into `src-tauri/bin/`. No Go toolchain is involved.
 *
 * Failures are fatal on purpose: a cargo build failure or a missing artifact
 * exits non-zero, so the `pnpm host && pnpm build` hook stops before the UI
 * comes up instead of launching a shell that would talk to nothing.
 *
 * Usage:
 *   node tools/build-host.mjs
 *
 * Exit code: cargo's status on build failure; 1 on a missing or unwritable
 * artifact; 0 once the binaries have been copied into src-tauri/bin/.
 */

import { spawnSync } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync, statSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const desktopDir = resolve(here, "..");
const repoRoot = resolve(desktopDir, "..", "..");

const bins = [
  {
    // Studio loopback host; the shell spawns it for the kernel protocol.
    manifest: join(repoRoot, "gui", "apps", "reasonix-studio-host", "Cargo.toml"),
    binName: process.platform === "win32" ? "reasonix-studio-host.exe" : "reasonix-studio-host",
  },
  {
    // Standalone CLI; the bootstrap invokes `reasonix-rs import --from ...`.
    manifest: join(repoRoot, "core", "apps", "reasonix", "Cargo.toml"),
    binName: process.platform === "win32" ? "reasonix-rs.exe" : "reasonix-rs",
  },
];

const destDir = join(desktopDir, "src-tauri", "bin");

// Cargo resolves the target directory from CARGO_TARGET_DIR, otherwise the
// workspace root's `target/`; mirror that resolution here.
const targetDir = process.env.CARGO_TARGET_DIR || join(repoRoot, "target");

function fail(message) {
  console.error(`host: ${message}`);
  process.exit(1);
}

for (const { manifest, binName } of bins) {
  if (!existsSync(manifest)) {
    fail(`kernel crate manifest not found at ${manifest}`);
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

  const built = join(targetDir, "release", binName);
  if (!existsSync(built) || !statSync(built).isFile()) {
    fail(`cargo reported success but ${built} is missing`);
  }

  mkdirSync(destDir, { recursive: true });
  copyFileSync(built, join(destDir, binName));
  console.log(`host: ${binName} -> ${join(destDir, binName)}`);
}
