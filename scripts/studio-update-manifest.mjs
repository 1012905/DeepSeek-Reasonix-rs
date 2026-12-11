#!/usr/bin/env node
// Generate the new Rust client's update catalog (`latest.json`) from the
// signed release artifacts in `dist/`.
//
// Schema (frozen for the Rust updater):
// {
//   "version": "1.0.0-alpha.4",
//   "notes": "<notes.md release asset URL>",
//   "pub_date": "<UTC RFC3339>",
//   "platforms": {
//     "windows-x86_64": { "url", "sha256", "signature", "size" }
//   }
// }
//
// This catalog is read only by the new Rust client, which fetches it from the
// update channel release the workflow also uploads it to. The retired Go
// client's `versions.json` index is a separate file and is NOT produced here.
//
// Usage:
//   node scripts/studio-update-manifest.mjs <dist-dir> <version> <tag> <notes-url> <out>

import { createHash } from "node:crypto";
import { readFileSync, readdirSync, statSync, writeFileSync } from "node:fs";
import { join, basename } from "node:path";
import { studioVersion } from "./release-version.mjs";

const [dist, versionArg, tag, notesUrl, out] = process.argv.slice(2);
// The shipped version is read from tauri.conf.json as the single source; the
// positional argument stays available for explicit overrides in CI.
const version = versionArg || studioVersion();
for (const [name, value] of [
  ["dist", dist],
  ["tag", tag],
  ["notes-url", notesUrl],
  ["out", out],
]) {
  if (!value) {
    console.error(`missing ${name}`);
    process.exit(2);
  }
}

function platformKey(fileName) {
  if (fileName.includes("-windows-amd64")) return "windows-x86_64";
  if (fileName.includes("-darwin-arm64")) return "darwin-arm64";
  if (fileName.includes("-linux-amd64")) return "linux-x86_64";
  return null;
}

const repo = process.env.GITHUB_REPOSITORY || "1012905/DeepSeek-Reasonix-rs";
const assetBase = `https://github.com/${repo}/releases/download/${tag}`;

const platforms = {};
const files = readdirSync(dist).filter((name) => !name.endsWith(".minisig"));

for (const fileName of files) {
  const key = platformKey(fileName);
  if (!key) continue;
  const filePath = join(dist, fileName);
  if (!statSync(filePath).isFile()) continue;

  const bytes = readFileSync(filePath);
  const sha256 = createHash("sha256").update(bytes).digest("hex");
  const sigName = `${fileName}.minisig`;
  const sigPath = join(dist, sigName);
  if (!statSync(sigPath).isFile()) {
    console.error(`::error::missing signature asset ${ sigName }`);
    process.exit(1);
  }

  platforms[key] = {
    url: `${assetBase}/${encodeURIComponent(fileName)}`,
    sha256,
    signature: `${assetBase}/${encodeURIComponent(sigName)}`,
    size: statSync(filePath).size,
  };
}

if (Object.keys(platforms).length === 0) {
  console.error("::error::no platform artifacts matched the manifest");
  process.exit(1);
}

const manifest = {
  version,
  notes: notesUrl,
  pub_date: new Date().toISOString().replace(/\.\d{3}Z$/, "Z"),
  platforms,
};

writeFileSync(out, `${JSON.stringify(manifest, null, 2)}\n`);
console.log(`wrote ${out} with ${Object.keys(platforms).length} platform(s)`);
