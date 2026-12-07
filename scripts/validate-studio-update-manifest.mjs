#!/usr/bin/env node
// Validate a `latest.json` update catalog against the frozen Rust-client
// schema and the release tag. Fails closed: a parse error, a version that
// does not match the tag, or a platform entry missing a verification field
// exits non-zero so the release job stops before publishing.
//
// Usage:
//   node scripts/validate-studio-update-manifest.mjs <manifest-path> <expected-version>

import { readFileSync } from "node:fs";
import { studioVersion } from "./release-version.mjs";

const [manifestPath, expectedVersionArg] = process.argv.slice(2);
if (!manifestPath) {
  console.error("usage: validate-studio-update-manifest.mjs <manifest-path> [expected-version]");
  process.exit(2);
}
// Default to the shipped version read from tauri.conf.json; an explicit
// positional override stays available for tag-driven CI checks.
const expectedVersion = expectedVersionArg || studioVersion();

let manifest;
try {
  manifest = JSON.parse(readFileSync(manifestPath, "utf8"));
} catch (err) {
  console.error(`::error::manifest is not parseable JSON: ${err.message}`);
  process.exit(1);
}

const failures = [];

if (manifest.version !== expectedVersion) {
  failures.push(`version ${manifest.version} does not match tag ${expectedVersion}`);
}
if (typeof manifest.notes !== "string" || manifest.notes === "") {
  failures.push("notes must be a non-empty string");
}
if (typeof manifest.pub_date !== "string" || manifest.pub_date === "") {
  failures.push("pub_date must be a non-empty string");
}

if (!manifest.platforms || typeof manifest.platforms !== "object") {
  failures.push("platforms must be an object");
} else {
  for (const [platform, entry] of Object.entries(manifest.platforms)) {
    const prefix = `platforms.${platform}`;
    if (!entry || typeof entry !== "object") {
      failures.push(`${prefix}: entry must be an object`);
      continue;
    }
    for (const field of ["url", "sha256", "signature"]) {
      if (typeof entry[field] !== "string" || entry[field] === "") {
        failures.push(`${prefix}.${field} is missing or not a string`);
      }
    }
    if (typeof entry.size !== "number" || !Number.isInteger(entry.size) || entry.size <= 0) {
      failures.push(`${prefix}.size must be a positive integer`);
    }
    if (entry.sha256 && !/^[0-9a-f]{64}$/.test(entry.sha256)) {
      failures.push(`${prefix}.sha256 is not a 64-char lowercase hex digest`);
    }
    for (const field of ["url", "signature"]) {
      const value = entry[field];
      if (value && !/^https:\/\//.test(value)) {
        failures.push(`${prefix}.${field} must be an https URL`);
      }
    }
  }
}

if (failures.length > 0) {
  for (const failure of failures) console.error(`::error::${failure}`);
  process.exit(1);
}

console.log(`latest.json valid: version ${manifest.version}, ${Object.keys(manifest.platforms).length} platform(s)`);
