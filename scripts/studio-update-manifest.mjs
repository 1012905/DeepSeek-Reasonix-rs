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
import { existsSync, readFileSync, readdirSync, statSync, writeFileSync } from "node:fs";
import { join } from "node:path";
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

// Each platform key names exactly one artifact, so the pairing is written out
// rather than read off a platform substring: one leg ships several files that
// share its suffix (Windows an installer and a bootstrap, macOS a dmg and a
// zip, Linux a deb, an rpm and an AppImage), and a substring test lets
// whichever the directory happened to list last become what every client on
// that platform downloads.
const SERVED = [
  ["windows-x86_64", "-windows-amd64-installer.exe"],
  ["darwin-arm64", "-darwin-arm64.zip"],
  ["linux-x86_64", "-linux-amd64.rpm"],
];

const repo = process.env.GITHUB_REPOSITORY || "1012905/DeepSeek-Reasonix-rs";
const assetBase = `https://github.com/${repo}/releases/download/${tag}`;

const files = readdirSync(dist).filter((name) => !name.endsWith(".minisig"));
const platforms = {};
const unserved = [];

for (const [key, suffix] of SERVED) {
  const matches = files.filter((name) => name.endsWith(suffix) && statSync(join(dist, name)).isFile());
  if (matches.length === 0) {
    unserved.push(`${key}: no artifact ending ${suffix}`);
    continue;
  }
  if (matches.length > 1) {
    console.error(`::error::${key} would be served by ${matches.length} artifacts: ${matches.join(", ")}`);
    process.exit(1);
  }
  const fileName = matches[0];
  const filePath = join(dist, fileName);
  const sigName = `${fileName}.minisig`;
  if (!existsSync(join(dist, sigName))) {
    console.error(`::error::missing signature asset ${sigName}`);
    process.exit(1);
  }
  const bytes = readFileSync(filePath);
  const sha256 = createHash("sha256").update(bytes).digest("hex");
  platforms[key] = {
    url: `${assetBase}/${encodeURIComponent(fileName)}`,
    sha256,
    signature: `${assetBase}/${encodeURIComponent(sigName)}`,
    size: statSync(filePath).size,
  };
}

if (unserved.length > 0) {
  console.error(`::error::the catalog would leave a platform with nothing to fetch: ${unserved.join("; ")}`);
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
