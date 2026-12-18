#!/usr/bin/env node
// Fails when a test prints a credential that is not one of its own fixtures, and when
// a published document carries a credential-shaped literal at all.
//
// A test suite may print sk-legacy-123 because it wrote it a line earlier. It
// may not print a value that exists only in the developer's real credential
// store — that means the suite reached past its sandbox. The difference between
// the two is whether the value appears anywhere in the test sources.
//
//   node scripts/credential-leak-check.mjs [crate]
//   node scripts/credential-leak-check.mjs --docs [file…]
//
// Exit 0 clean, 1 leaked. Values are never printed; a short digest identifies
// them across runs so a fix can be verified against the same finding.

import { execFileSync } from "node:child_process";
import { readFileSync, readdirSync, statSync } from "node:fs";
import path from "node:path";
import { createHash } from "node:crypto";
import { fileURLToPath } from "node:url";

// Anything shaped like a provider token. Deliberately loose: a false positive
// costs one look at the fixtures, a false negative costs a leaked key.
export const SECRET = /\b(?:sk|pk|api|key|token)[-_][A-Za-z0-9_-]{6,}\b/gi;

// The shapes scripts/security-report.mjs claims to redact out of a published tool's
// output. A generated document is not allowed to be its own fixture, so these are
// checked with no excuse list at all — the file is written by a program, and a value
// in it is a value the program failed to strip.
export const DOC_SHAPES = [
  SECRET,
  /\b(?:AKIA|ASIA)[0-9A-Z]{16}\b/g,
  /\bgithub_pat_[A-Za-z0-9_]+/g,
  /\bgh[pousr]_[A-Za-z0-9]+\b/g,
  /\bnpm_[A-Za-z0-9]{36}\b/g,
  /\/\/[^\s/:@]+:[^\s@/]+@/g,
];

// The documents this repository publishes from a machine run. Markdown was outside the
// scanned universe entirely, which left the one file this generator writes unchecked by
// anything — the redaction pass in security-report.mjs was the only guard, alone.
export const PUBLISHED = ["docs/SECURITY_POSTURE.md"];

const digest = (s) => createHash("sha256").update(s).digest("hex").slice(0, 8);
const redact = (s) => `${s.slice(0, 3)}…${s.length} chars, sha256:${digest(s)}`;

// A finding must identify the line it came from without republishing the value, or the
// check that catches a leak becomes the thing that prints it into the step log.
export function mask(value) {
  let out = String(value);
  for (const pattern of DOC_SHAPES) out = out.replace(new RegExp(pattern.source, "gi"), "[redacted]");
  return out;
}

// Sources are what a test could have written on purpose; documents are output.
export const SOURCE_EXT = /\.(rs|ts|tsx|js|mjs|json|toml|ya?ml)$/;
export const DOC_EXT = /\.(md|mdx)$/;

export function collectSources(dir, out = [], pattern = SOURCE_EXT) {
  for (const name of readdirSync(dir)) {
    const p = path.join(dir, name);
    if (statSync(p).isDirectory()) {
      if (name !== "node_modules" && name !== ".git") collectSources(p, out, pattern);
    } else if (pattern.test(name)) {
      out.push(p);
    }
  }
  return out;
}

export function readText(file) {
  try {
    return readFileSync(file, "utf8");
  } catch {
    return null;
  }
}

// Everything written down in the source tree is a fixture by definition — it cannot
// have come from the machine running the tests. Documents are excluded on purpose: a
// credential that leaked into a published file must not purchase immunity for the next
// run, which is what self-whitelisting the committed output would do.
export function fixturesFrom(dir, read = readText) {
  const fixtures = new Set();
  for (const file of collectSources(dir)) {
    const text = read(file);
    if (text === null) continue;
    for (const m of text.matchAll(SECRET)) fixtures.add(m[0]);
  }
  return fixtures;
}

export function documentLeaks(files, read = readText) {
  const leaked = new Map();
  for (const file of files) {
    const text = read(file);
    if (text === null) {
      leaked.set(`${file}:missing`, { file, digest: "missing", context: "the published document does not exist" });
      continue;
    }
    for (const line of text.split(/\r?\n/)) {
      for (const pattern of DOC_SHAPES) {
        for (const m of line.matchAll(pattern)) {
          const key = `${file}:${digest(m[0])}`;
          if (!leaked.has(key)) leaked.set(key, { file, digest: digest(m[0]), context: mask(line.trim()).slice(0, 120) });
        }
      }
    }
  }
  return leaked;
}

export function checkDocuments(files = PUBLISHED, read = readText) {
  const leaked = documentLeaks(files, read);
  console.log(`documents: ${files.join(", ")}`);
  const unreadable = [...leaked.values()].filter((row) => row.digest === "missing");
  if (unreadable.length) {
    console.log("\nFAILED — a published document could not be read, so nothing about it is proven:");
    for (const row of unreadable) console.log(`  ${row.file}`);
    return 1;
  }
  if (leaked.size) {
    console.log(`\nLEAKED — ${leaked.size} credential-shaped literal(s) in generated documents:\n`);
    for (const row of leaked.values()) {
      console.log(`  ${row.file} sha256:${row.digest}`);
      console.log(`    context: ${row.context}\n`);
    }
    console.log("A generated document is written by scripts/security-report.mjs, whose redaction");
    console.log("pass should have stripped this. Fix the generator, then regenerate the document.");
    return 1;
  }
  console.log("\nCLEAN — no credential-shaped literal in the published documents.");
  return 0;
}

async function main(argv) {
  if (argv[0] === "--docs") {
    return checkDocuments(argv.length > 1 ? argv.slice(1) : PUBLISHED);
  }
  const pkg = argv[0] ?? "reasonix-config";
  const fixtures = fixturesFrom(".");

  let output = "";
  try {
    output = execFileSync("cargo", ["test", "-p", pkg, "--", "--nocapture"], {
      encoding: "utf8",
      maxBuffer: 64 * 1024 * 1024,
      stdio: ["ignore", "pipe", "pipe"],
    });
  } catch (err) {
    output = `${err.stdout ?? ""}${err.stderr ?? ""}`;
  }

  const leaked = new Map();
  for (const line of output.split("\n")) {
    for (const m of line.matchAll(SECRET)) {
      if (fixtures.has(m[0])) continue;
      if (!leaked.has(m[0])) leaked.set(m[0], line.trim().slice(0, 120));
    }
  }

  console.log(`crate:   ${pkg}`);
  console.log(`fixtures: ${fixtures.size} credential-shaped literals found in repo sources`);

  const documents = checkDocuments();
  if (leaked.size === 0 && documents === 0) {
    console.log("\nCLEAN — every credential printed by the suite is one of its own fixtures.");
    return 0;
  }
  if (leaked.size) {
    console.log(`\nLEAKED — ${leaked.size} value(s) printed that exist nowhere in the sources:\n`);
    for (const [value, context] of leaked) {
      console.log(`  ${redact(value)}`);
      console.log(`    context: ${context.replace(value, "<redacted>")}\n`);
    }
    console.log("A value the suite did not write can only have come from the machine's");
    console.log("real credential store, which means the test escaped its sandbox.");
  }
  return 1;
}

const invoked = process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (invoked) {
  main(process.argv.slice(2)).then((code) => {
    process.exitCode = code;
  });
}
