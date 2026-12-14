#!/usr/bin/env node
// Validate the rollback index (`studio-versions.json`) the Rust client reads:
// the frozen envelope, the release the pipeline just published, and the
// newest-first order the client relies on to offer a rollback. Fails closed so
// a release job stops instead of serving a truncated or reordered history.
//
// Usage:
//   node scripts/validate-studio-versions-index.mjs <index-path> [version] [tag]

import { readFileSync } from "node:fs";

const [indexPath, expectedVersionArg, expectedTagArg] = process.argv.slice(2);
if (!indexPath) {
  console.error("usage: validate-studio-versions-index.mjs <index-path> [version] [tag]");
  process.exit(2);
}
const repo = process.env.GITHUB_REPOSITORY || "1012905/DeepSeek-Reasonix-rs";
const assetBase = `https://github.com/${repo}/releases/download/`;
const bare = (value) => String(value ?? "").replace(/^v/, "");
const expectedVersion = expectedVersionArg ? bare(expectedVersionArg) : null;
const expectedTag = expectedTagArg || (expectedVersion ? `studio-v${expectedVersion}` : null);

function parseSemver(value) {
  const core = bare(value).split("+")[0];
  const dash = core.indexOf("-");
  const numbers = (dash === -1 ? core : core.slice(0, dash))
    .split(".")
    .map((part) => Number.parseInt(part, 10) || 0);
  return { numbers, pre: dash === -1 ? null : core.slice(dash + 1).split(".") };
}

// Mirrors the index builder's ordering: core first, a release above its
// prerelease, numeric identifiers below alphanumeric ones, fewer identifiers below
// more. An out-of-order published index is a real defect, not a cosmetic one.
function compareSemver(left, right) {
  const a = parseSemver(left);
  const b = parseSemver(right);
  for (let i = 0; i < 3; i += 1) {
    const delta = (a.numbers[i] ?? 0) - (b.numbers[i] ?? 0);
    if (delta !== 0) return delta < 0 ? -1 : 1;
  }
  if (a.pre === null) return b.pre === null ? 0 : 1;
  if (b.pre === null) return -1;
  for (let i = 0; i < Math.max(a.pre.length, b.pre.length); i += 1) {
    const x = a.pre[i];
    const y = b.pre[i];
    if (x === undefined) return -1;
    if (y === undefined) return 1;
    const xNum = /^[0-9]+$/.test(x);
    const yNum = /^[0-9]+$/.test(y);
    if (xNum && yNum) {
      const delta = Number(x) - Number(y);
      if (delta !== 0) return delta < 0 ? -1 : 1;
      continue;
    }
    if (xNum !== yNum) return xNum ? -1 : 1;
    if (x !== y) return x < y ? -1 : 1;
  }
  return 0;
}

let index;
try {
  index = JSON.parse(readFileSync(indexPath, "utf8"));
} catch (err) {
  console.error(`::error::${indexPath} is not parseable JSON: ${err.message}`);
  process.exit(1);
}

const failures = [];
const rows = (list) => (Array.isArray(list) ? list : []);

if (!index || typeof index !== "object" || Array.isArray(index)) {
  console.error(`::error::${indexPath} is not a versions index`);
  process.exit(1);
}
if (index.schemaVersion !== 1) {
  failures.push(`schemaVersion must be 1, got ${JSON.stringify(index.schemaVersion)}`);
}
if (typeof index.updatedAt !== "string" || index.updatedAt === "") {
  failures.push("updatedAt must be a non-empty string");
}
if (!Array.isArray(index.versions)) {
  failures.push("versions must be an array");
}
if ("withdrawn" in index && !Array.isArray(index.withdrawn)) {
  failures.push("withdrawn must be an array when present");
}

const downloadUrl = (value) =>
  typeof value === "string" && value.startsWith(assetBase) && /\/studio-v[^/]+\/[^/]+$/.test(value);

const listed = rows(index.versions);
const withdrawn = rows(index.withdrawn);
const seen = new Set();
for (const [position, row] of listed.entries()) {
  const prefix = `versions[${position}]`;
  if (!row || typeof row !== "object") {
    failures.push(`${prefix} must be an object`);
    continue;
  }
  if (!bare(row.version)) failures.push(`${prefix}.version is missing`);
  else if (seen.has(bare(row.version))) failures.push(`${prefix}.version ${row.version} is listed twice`);
  else seen.add(bare(row.version));
  for (const field of ["tag", "channel", "publishedAt"]) {
    if (typeof row[field] !== "string" || row[field] === "") {
      failures.push(`${prefix}.${field} is missing or not a string`);
    }
  }
  if (!downloadUrl(row.manifest)) {
    failures.push(`${prefix}.manifest must be a ${assetBase}<studio-tag>/latest.json URL`);
  }
  if ("notes" in row && !downloadUrl(row.notes)) {
    failures.push(`${prefix}.notes must be a release asset URL under ${assetBase}`);
  }
  if (row.tag && row.manifest && !row.manifest.includes(`/${row.tag}/`)) {
    failures.push(`${prefix}.manifest is not under its own tag ${row.tag}`);
  }
  if (position > 0) {
    const delta = compareSemver(listed[position - 1].version, row.version);
    if (delta < 0) {
      failures.push(`${prefix}: ${row.version} outranks ${listed[position - 1].version}, so versions is not newest-first`);
    }
  }
}
for (const [position, row] of withdrawn.entries()) {
  const prefix = `withdrawn[${position}]`;
  if (!row || typeof row !== "object") {
    failures.push(`${prefix} must be an object`);
    continue;
  }
  if (!bare(row.version)) failures.push(`${prefix}.version is missing`);
  else if (seen.has(bare(row.version))) {
    failures.push(`${prefix}.version ${row.version} is both listed and withdrawn`);
  }
  if (!downloadUrl(row.manifest)) failures.push(`${prefix}.manifest must be a per-tag latest.json URL`);
  if (typeof row.reason !== "string" || row.reason.trim() === "") {
    failures.push(`${prefix}.reason must be a non-empty string`);
  }
}

if (expectedVersion !== null) {
  const matches = listed.filter((row) => bare(row.version) === expectedVersion);
  if (matches.length !== 1) {
    failures.push(`versions must list ${expectedVersion} exactly once, found ${matches.length}`);
  } else if (expectedTag && (matches[0].tag !== expectedTag || !matches[0].manifest?.includes(`/${expectedTag}/`))) {
    failures.push(`${expectedVersion} must point at the ${expectedTag} release`);
  }
}

if (listed.length === 0) {
  failures.push("versions must not be empty");
}

if (failures.length > 0) {
  for (const failure of failures) console.error(`::error::${failure}`);
  process.exit(1);
}

console.log(
  `studio-versions.json valid: ${listed.length} release(s), ${withdrawn.length} withdrawn, newest ${listed[0]?.version ?? "none"}`,
);
