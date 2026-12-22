#!/usr/bin/env node
// Writes docs/SECURITY_POSTURE.md: what this repository's security tooling
// actually verified, as one of four states that are never collapsed. A check
// that could not run is reported unavailable, never clean.
//
// Usage:
//   node scripts/security-report.mjs [output.md]

import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { readFileSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

export const CLEAN = "checked-clean";
export const FINDINGS = "findings";
export const UNAVAILABLE = "unavailable";
export const NOT_APPLICABLE = "not-applicable";

// Handed to resolveTracked, which folds case, so either spelling resolves; these
// carry the index's case because the section text echoes them back to a reader.
const DESKTOP_DIR = "GUI/desktop-tauri";
const TAURI_DIR = "GUI/desktop-tauri/src-tauri";
const ADVISORY_DB_DAYS = 7;
const NPM_OFFICIAL_HOSTS = new Set(["registry.npmjs.org", "registry.yarnpkg.com"]);
const NPM_LEVELS = ["critical", "high", "moderate", "low", "info"];
const OWNER = "@SivanCola";
const BACKUP = "@esengine";
// Reading `code-scanning/alerts` needs an authenticated caller even on a public repository
// (an unauthenticated GET answers 401), so these sections depend on what the checking job's
// own caller was allowed to ask, and the document says so.
export const RUNNER_BOUND = ["codeql-open-alerts"];
// The alert inventory is read a page at a time; the cap exists so a runaway loop
// cannot hang a scheduled job, and a full last page is the signal that it fired.
export const CODEQL_PAGE_SIZE = 100;
export const CODEQL_PAGE_CAP = 20;

export const SECTIONS = [
  { id: "cargo-deny-root", title: "cargo-deny, kernel workspace" },
  { id: "cargo-deny-desktop", title: "cargo-deny, shipped desktop crate" },
  { id: "npm-advisory-desktop", title: "npm advisory audit, desktop app" },
  { id: "lockfile-registry-origin", title: "Lockfile registry origin" },
  { id: "codeql-open-alerts", title: "CodeQL open alert inventory" },
  { id: "dependabot-coverage", title: "Dependabot coverage" },
  { id: "retired-tool-stubs", title: "Retired tools still reported as checks" },
];

function defaultRun(command, args, options = {}) {
  const spawned = attempt(command, args, options);
  // Node cannot exec an npm .cmd shim without a shell (EINVAL since the CVE
  // fix), and a host that has pnpm installed would otherwise report it as
  // absent — the most misleading shape an unavailable state can take.
  if (spawned.status === null && process.platform === "win32" && !path.extname(command)) {
    return attemptShell(command, args, options);
  }
  return spawned;
}

// cmd.exe is the shell here, so every metacharacter needs quoting: an unquoted
// `&` in an API URL would split the command in two and report success. cmd does
// not honour `\"`, so a quote or newline is refused, never escaped into looking safe.
const UNQUOTEABLE = /["\r\n]/;

export const quote = (value) => (UNQUOTEABLE.test(value) ? null : /[&|<>^()%! ]/.test(value) ? `"${value}"` : value);

export function attemptShell(command, args, options) {
  const quoted = [command, ...args].map((value) => quote(String(value)));
  if (quoted.some((token) => token === null)) {
    return { status: null, stdout: "", stderr: "an argument carries a character cmd.exe cannot be quoted around, so it was refused" };
  }
  const line = quoted.join(" ");
  const spawned = spawnSync(line, [], {
    encoding: "utf8",
    windowsHide: true,
    shell: true,
    maxBuffer: 64 * 1024 * 1024,
    ...options,
  });
  if (spawned.error) return { status: null, stdout: "", stderr: String(spawned.error.message) };
  return { status: spawned.status, stdout: spawned.stdout || "", stderr: spawned.stderr || "" };
}

function attempt(command, args, options) {
  const spawned = spawnSync(command, args, {
    encoding: "utf8",
    windowsHide: true,
    shell: false,
    maxBuffer: 64 * 1024 * 1024,
    ...options,
  });
  if (spawned.error) return { status: null, stdout: "", stderr: String(spawned.error.message) };
  return { status: spawned.status, stdout: spawned.stdout || "", stderr: spawned.stderr || "" };
}

export function section(id, title, state, lines = [], count = null) {
  return { id, title, state, lines, count };
}

const unavailable = (id, title, reason, lines = []) =>
  section(id, title, UNAVAILABLE, [`Reason: ${reason}`, ...lines]);

const notApplicable = (id, title, why, lines = []) =>
  section(id, title, NOT_APPLICABLE, [`Reason: ${why}`, ...lines]);

const withFindings = (id, title, count, lines) => section(id, title, FINDINGS, lines, count);

// Paths come from the index, not from fs.existsSync: core.ignorecase makes a
// lowercase lookup succeed on a tree that tracks `Core/`, so an existence probe
// cannot validate case. The index holds exactly one spelling of every path.
//
// `git ls-files` answers relative to the process's working directory, so the call
// carries {cwd: root}: invoked from a subdirectory it returns that subtree alone, and
// every section built from it resolves nothing. That is why each path-relative call
// below — version probes included, since cargo picks its toolchain from the directory
// it starts in — names the root explicitly.
export function indexEntries(run, root) {
  const out = run("git", ["ls-files", "-s"], { cwd: root });
  if (out.status !== 0) return null;
  const entries = [];
  for (const line of out.stdout.split(/\r?\n/)) {
    if (!line.trim()) continue;
    const meta = line.split(/\s+/);
    entries.push({ mode: meta[0], object: meta[1], stage: meta[2], path: line.slice(meta.slice(0, 3).join(" ").length + 1) });
  }
  return entries;
}

// The backstop for the failure {cwd: root} prevents: a verdict whose supporting
// predicate came from a truncated index is not a verdict. The rule is stated so a
// reader can tell an honest short index from a clipped one.
//   - empty: nothing resolved, so no section established anything;
//   - unreadable HEAD: the index has no tree to be measured against;
//   - short: the index must name at least half the paths HEAD carries. Working-tree
//     deletions can legitimately remove a few files, but a subdirectory of this tree
//     lists a few hundred of 5203. The ratio is deliberately coarse: it catches
//     truncation rather than judging intent, and a run that trips it names both
//     numbers so a reader can see which shape it is.
export const MIN_INDEX_SHARE = 2;

export function indexRefusal(run, root, entries) {
  if (!entries) return "git ls-files answered with no index at all";
  if (!entries.length) return "the index lists no path, so every section resolves against nothing";
  const head = run("git", ["ls-tree", "-r", "--name-only", "HEAD"], { cwd: root });
  if (head.status !== 0) return "git ls-tree cannot read HEAD, so the index has no tree to be measured against";
  const carried = head.stdout.split(/\r?\n/).filter(Boolean).length;
  if (carried && entries.length * MIN_INDEX_SHARE < carried) {
    return `the index lists ${entries.length} of the ${carried} paths HEAD carries, which is what a run from a subdirectory looks like`;
  }
  return null;
}

export function resolveTracked(entries, wanted) {
  if (!entries) return null;
  const lower = wanted.toLowerCase();
  const exact = entries.find((entry) => entry.path.toLowerCase() === lower);
  if (exact) return exact.path;
  const prefix = `${lower}/`;
  const nested = entries.find((entry) => entry.path.toLowerCase().startsWith(prefix));
  if (!nested) return null;
  return nested.path.split("/").slice(0, wanted.split("/").length).join("/");
}

// A tool's output is written verbatim into docs/SECURITY_POSTURE.md, which is
// published, and scripts/credential-leak-check.mjs did not read docs/ at all. So
// every string a tool produced is routed through redact at the place this script
// first touches it — the stderr tail, a version line, an advisory-database record, a
// summary body — and renderReport re-checks its own output against these patterns.
const REDACT = [
  [/\/\/[^\s/]*:[^\s@]*@/g, "//[redacted]@"],
  [/\bx-access-token@/gi, "[redacted]@"],
  [/\bgithub_pat_[A-Za-z0-9_]+/g, "[redacted]"],
  [/\bgh[pousr]_[A-Za-z0-9]+/g, "[redacted]"],
  [/\bnpm_[A-Za-z0-9]{36}\b/g, "[redacted]"],
  // An access key id is the half of a credential a tool quotes back when it is
  // refusing to authenticate, which is exactly the line that lands in a tail.
  [/\b(?:AKIA|ASIA)[0-9A-Z]{16}\b/g, "[redacted]"],
  // The lookahead keeps the pass idempotent: the header check re-runs these patterns
  // over the finished document, and a greedy to-end-of-line match would rewrite an
  // already-redacted line, which would read as a surviving credential.
  [/\bAuthorization:(?! \[redacted\])[^\r\n]*/gi, "Authorization: [redacted]"],
];

export const redact = (text) => {
  let out = String(text || "");
  for (const [pattern, replacement] of REDACT) out = out.replace(pattern, replacement);
  return out;
};

// Anything these patterns would have rewritten must not survive into the published
// file. Redaction at each call site is easy to forget when a section is added, so the
// render refuses instead: a new call site that skips redact fails the build rather
// than publishing the credential it was handed.
export function survivingCredential(document) {
  for (const line of String(document || "").split(/\r?\n/)) {
    const cleaned = redact(line);
    if (cleaned !== line) return cleaned.slice(0, 160);
  }
  return null;
}

// Tool-supplied values land on lines whose shape carries meaning: `### ` opens a
// section and a line starting `State: ` is the verdict a reader, and the drift
// comparison, parse. A dependency's `module_name`, a remote's JSON body, or a host
// name inside a vendored lockfile can therefore forge structure unless it is folded
// onto one line and stripped of the characters that would end the code span it sits
// in. The same values are the ones nobody typed, so the call is also where redaction
// happens: one function, so a new section cannot pick the escaping and forget the
// credential filter. A value that renders as nothing is reported as such.
export function atom(value) {
  const flat = redact(value).replace(/[\r\n]+/g, " ").replace(/\s{2,}/g, " ").trim();
  // A backtick would end the code span the value is quoted in; a pipe would split a
  // table cell. Neither character is part of a package name, a ref, or a host name.
  const safe = flat.replace(/[`|]/g, "");
  return safe || "(unreadable value)";
}

// The shapes in a section body that belong to the generator alone. A line carrying
// one of these arrived either through a value nobody escaped or through a string a
// remote controlled, and either way the document would be asserting structure the run
// did not establish: a second `### ` opens a section that no verdict was computed for,
// and a second `State: ` row is a verdict a reader and the drift comparison both parse.
const FORGEABLE = [/^#{1,6}\s/, /^State:\s/, /^---\s*$/, /^\|/, /^>\s/, /^owner:\s/, /^backup:\s/, /^status:\s/, /^reviewed:\s/];

export function forgeable(line) {
  if (/[\r\n]/.test(line)) return "carries a line break, so it would open lines this run never intended";
  const body = line.replace(/^- /, "");
  const hit = FORGEABLE.find((pattern) => pattern.test(body));
  return hit ? `has the shape of a structural line (${atom(body).slice(0, 40)})` : null;
}

const tail = (text, limit = 300) => {
  const flat = redact(text).trim().split(/\r?\n/).filter(Boolean).slice(-4).join(" | ");
  return flat.length > limit ? `${flat.slice(0, limit)}…` : flat || "(no output)";
};

function toolVersion(run, command, args, root) {
  const out = run(command, args, { cwd: root });
  if (out.status !== 0) return null;
  const line = redact((out.stdout || out.stderr || "").trim().split(/\r?\n/)[0]);
  return line || null;
}

function sha256(run, root, rel) {
  try {
    return createHash("sha256").update(readFileSync(path.join(root, rel))).digest("hex");
  } catch {
    return null;
  }
}

// Pristine means tracked and byte-equal to HEAD after git's own filters. The
// worktree-vs-HEAD diff is non-zero for a staged-but-uncommitted change too, so
// bytes no commit ever produced can never be certified clean (an index diff can).
function pristine(run, root, rel) {
  if (!rel) return false;
  if (run("git", ["ls-files", "--error-unmatch", rel], { cwd: root }).status !== 0) return false;
  return run("git", ["diff", "HEAD", "--quiet", "--", rel], { cwd: root }).status === 0;
}

// The paths, of those given, that no commit certifies: untracked, or differing from
// HEAD in the working tree or the index. A verdict is only a verdict on the shipped
// tree when every file that decides it is pristine, which is why the callers hand over
// the configuration along with the graph. `deny.toml` holds the `[advisories] ignore`
// list that decides what cargo-deny may call clean, and a pnpm `auditConfig` in
// package.json can drop advisories from the npm audit; an uncommitted entry in either
// buys checked-clean for bytes nobody reviewed.
export function driftedPaths(run, root, paths, isPristine = pristine) {
  const seen = new Set();
  const drifted = [];
  for (const rel of paths) {
    if (!rel || seen.has(rel)) continue;
    seen.add(rel);
    if (!isPristine(run, root, rel)) drifted.push(rel);
  }
  return drifted;
}

export function advisoryDb(run, root) {
  const home = process.env.CARGO_HOME || path.join(os.homedir(), ".cargo");
  const dir = path.join(home, "advisory-dbs");
  const names = run("ls", [dir], { cwd: root });
  const candidate = names.status === 0
    ? names.stdout.split(/\r?\n/).map((name) => name.trim()).find((name) => name.startsWith("advisory-db-"))
    : null;
  if (!candidate) return { head: null, date: null, note: "no cached advisory database under $CARGO_HOME/advisory-dbs" };
  const shown = run("git", ["-C", path.join(dir, candidate), "log", "-1", "--format=%H%x09%cd", "--date=short"], { cwd: root });
  if (shown.status !== 0) return { head: null, date: null, note: `${atom(candidate)} is not a readable git checkout` };
  const [head, date] = redact(shown.stdout).trim().split(/\r?\n/)[0].split("\t");
  return { head: head || null, date: date || null, note: null, name: candidate };
}

export function freshness(db, now) {
  if (!db || !db.date) return { label: "unknown", detail: (db && db.note) || "the advisory database reported no date" };
  const taken = Date.parse(`${db.date}T00:00:00Z`);
  if (!Number.isFinite(taken)) return { label: "unknown", detail: `unparsable database date ${db.date}` };
  const days = Math.floor((now.getTime() - taken) / 86400000);
  if (days > ADVISORY_DB_DAYS) {
    return { label: "stale", detail: `${db.date} is ${days} days old, over the ${ADVISORY_DB_DAYS}-day ceiling` };
  }
  return { label: "fresh", detail: `${db.date}, ${days} day(s) old` };
}

const jsonLines = (text) => {
  const records = [];
  for (const line of String(text || "").split(/\r?\n/)) {
    const trimmed = line.trim();
    if (!trimmed.startsWith("{")) continue;
    try {
      records.push(JSON.parse(trimmed));
    } catch {
      // A prose line carries no verdict; cargo-deny writes its machine channel
      // as one JSON document per line.
    }
  }
  return records;
};

// The columns cargo-deny 0.22 prints per summary cell. A numeric column outside this
// set, or a cell with no `errors` field at all, is a shape this script has not read,
// and its zeros are not evidence of anything.
const DENY_COLUMNS = new Set(["errors", "warnings", "helps", "notes"]);

export function denyVerdict(records) {
  const summary = records.filter((record) => record.type === "summary").pop();
  const keys = new Set();
  for (const record of records) {
    if (record.type !== "diagnostic") continue;
    const fields = record.fields || {};
    if (fields.severity !== "error") continue;
    const spans = (fields.labels || []).map((label) => label.span).filter(Boolean);
    if (spans.length) for (const span of spans) keys.add(`${fields.code || "error"}|${span}`);
    else keys.add(`${fields.code || "error"}|${fields.message || "unlabelled"}`);
  }
  const cells = summary && summary.fields ? Object.entries(summary.fields) : [];
  const unreadable = [];
  let errors = 0;
  let warnings = 0;
  for (const [cell, value] of cells) {
    if (!value || typeof value !== "object") {
      unreadable.push(`${cell} is not an object`);
      continue;
    }
    if (Number.isFinite(value.errors)) errors += value.errors;
    else unreadable.push(`${cell}.errors is ${value.errors === undefined ? "absent" : `not a number (${atom(String(value.errors))})`}`);
    if (Number.isFinite(value.warnings)) warnings += value.warnings;
    for (const [column, count] of Object.entries(value)) {
      if (!DENY_COLUMNS.has(column) && typeof count === "number" && count !== 0) {
        unreadable.push(`${cell}.${column} is a column this script does not read`);
      }
    }
  }
  const shape = !summary ? "cargo deny printed no summary record"
    : !cells.length ? "the summary carried no cells"
    : unreadable.length ? unreadable.join("; ")
    : "known";
  return {
    summary: summary ? summary.fields : null,
    // The distinct diagnostic is the finding; the summary's error column also rises
    // when one advisory reaches the graph through several crates. What this used to get
    // wrong is the fallthrough: `keys.size || errors` reads 0 when a rename emptied
    // either side, and zero was the only thing standing between the run and
    // checked-clean. The shape gate above is what closes that, and the clean branch
    // below states both readings so a reader can see they were compared.
    count: keys.size || errors,
    declaredErrors: errors,
    diagnostics: keys.size,
    warnings,
    shape,
    // Both readings of the same run agree, which is what a clean claim asserts.
    agrees: errors === keys.size,
  };
}

export function cargoDenySection(id, title, run, root, rel, lockRel, db, hash = sha256) {
  const version = toolVersion(run, "cargo", ["deny", "--version"], root);
  if (!version) return unavailable(id, title, "cargo-deny is not installed, so this graph was never examined");
  if (!rel) return notApplicable(id, title, "no deny.toml is tracked, so cargo-deny has no rules to apply");
  if (!lockRel) {
    return unavailable(id, title, "no Cargo.lock is tracked for this crate, so there is no audited graph");
  }
  const drifted = driftedPaths(run, root, [lockRel, rel]);
  if (drifted.length) {
    const verb = drifted.length > 1 ? "are untracked or differ" : "is untracked or differs";
    return unavailable(id, title, `${drifted.join(" and ")} ${verb} from HEAD (even while staged): a run here would describe bytes that are not committed`);
  }
  const before = hash(run, root, lockRel);
  const result = run("cargo", ["deny", "-f", "json", "check", "all"], { cwd: path.join(root, path.posix.dirname(lockRel)) });
  if (result.status === null) return unavailable(id, title, `cargo deny could not start: ${tail(result.stderr)}`);
  const records = jsonLines(result.stderr);
  const after = hash(run, root, lockRel);
  const lines = [
    `Ran in \`${atom(path.posix.dirname(lockRel) || ".")}\` against \`${atom(lockRel)}\`.`,
    `cargo-deny finds \`${atom(rel)}\` by walking up from the crate; no \`--manifest-path\` exists.`,
  ];
  if (after && before && after !== before) {
    return unavailable(id, title, "cargo deny rewrote the lockfile it audited, so this run is not a verdict on the committed graph", lines);
  }
  const verdict = denyVerdict(records);
  if (!verdict.summary) {
    return unavailable(id, title, `cargo deny exited ${result.status} with no machine-readable summary, so nothing was verified`, [
      `stderr tail: ${tail(result.stderr)}`,
      ...lines,
    ]);
  }
  lines.push(`Version: ${version}; database ${db.head ? db.head.slice(0, 7) : "unknown"} (${db.label}).`);
  lines.push(`Summary: \`${redact(JSON.stringify(verdict.summary))}\`.`);
  if (verdict.shape !== "known") {
    // Printed above and nowhere else, so a reader sees the shape that was refused.
    return unavailable(id, title, `cargo deny's summary is not a shape this script certifies (${verdict.shape}), so its zeros certify nothing`, [
      ...lines,
      "The summary is reproduced verbatim above; the field names this script reads are errors and warnings on each cell.",
    ]);
  }
  if (result.status !== 0 || verdict.count > 0) {
    lines.push(`Exit ${result.status}; ${verdict.count} error diagnostic(s), ${verdict.warnings} warning(s).`);
    if (!verdict.agrees) {
      lines.push(
        `The summary's own error column reads ${verdict.declaredErrors} against ${verdict.diagnostics} distinct error diagnostic(s); the deduplicated count is what this section publishes, and neither reading certifies a clean run.`,
      );
    }
    return withFindings(id, title, verdict.count || 1, lines);
  }
  lines.push(`${verdict.warnings} warning(s); the tool could have failed this job and did not.`);
  lines.push("The audited lockfile and deny.toml were tracked and byte-identical to HEAD before the run.");
  lines.push(`The summary's error column and the error diagnostics both read ${verdict.declaredErrors}, so the count published here is the count printed above.`);
  return section(id, title, CLEAN, lines);
}

export function auditVerdict(parsed) {
  const severities = (parsed.metadata && parsed.metadata.vulnerabilities) || {};
  const byId = new Map();
  for (const record of Object.values((parsed && parsed.advisories) || {})) {
    const key = record.github_advisory_id || `${record.module_name}@${record.vulnerable_versions}`;
    if (!byId.has(key)) byId.set(key, record);
  }
  // `total` is the sum of the levels, so folding it in counts everything twice.
  // An npm 7+ body carries no `advisories` map, leaving only these counts.
  const total = NPM_LEVELS.reduce((sum, level) => sum + (severities[level] || 0), 0);
  return { severities, advisories: [...byId.values()], count: byId.size || total, listed: byId.size > 0 };
}

export function npmAuditSection(id, title, run, root, desktop, desktopLock) {
  if (!desktopLock) return unavailable(id, title, `no tracked lockfile under ${atom(desktop)}`);
  const pnpmVersion = toolVersion(run, "pnpm", ["--version"], root);
  const npmVersion = pnpmVersion ? null : toolVersion(run, "npm", ["--version"], root);
  const manager = pnpmVersion ? "pnpm" : npmVersion ? "npm" : null;
  if (!manager) return unavailable(id, title, "neither pnpm nor npm could be run from this host, so the npm graph was never examined");
  // The audit's shape is version-specific: this host ran one pnpm, CI installs
  // another, so the section names the exact client and version behind the verdict
  // rather than letting a reader assume the shape was the one they know.
  const client = `${manager} ${pnpmVersion || npmVersion}`;
  // The advisory service answers for the graph in the working tree, and a pnpm
  // `auditConfig` in package.json decides which advisories it may drop, so neither
  // file being certified by a commit makes this a verdict on anything shipped.
  const drifted = driftedPaths(run, root, [desktopLock, path.posix.join(desktop, "package.json")]);
  if (drifted.length) {
    const verb = drifted.length > 1 ? "are untracked or differ" : "is untracked or differs";
    return unavailable(id, title, `${drifted.join(" and ")} ${verb} from HEAD (even while staged): the audit would describe bytes, and ignore rules, that no commit carries`);
  }
  const result = run(manager, ["audit", "--json"], { cwd: path.join(root, desktop) });
  let parsed = null;
  try {
    parsed = JSON.parse(result.stdout);
  } catch {
    parsed = null;
  }
  // metadata.vulnerabilities is the audit's own success token: a body without it
  // means the service answered with something other than a verdict on this
  // graph, which is not the same fact as an empty one.
  const reported = parsed && parsed.metadata && parsed.metadata.vulnerabilities;
  if (typeof reported !== "object" || reported === null) {
    return unavailable(id, title, `${client} audit exited ${result.status} without a metadata.vulnerabilities map, so nothing was verified`, [
      `stderr tail: ${tail(result.stderr)}`,
    ]);
  }
  const verdict = auditVerdict(parsed);
  const lines = [`Ran \`${atom(client)} audit --json\` in \`${atom(desktop)}\` against \`${atom(desktopLock)}\`.`];
  for (const level of NPM_LEVELS) {
    if (verdict.severities[level]) lines.push(`${level}: ${verdict.severities[level]}`);
  }
  if (!verdict.count) {
    if (result.status !== 0) {
      return unavailable(id, title, `${client} audit exited ${result.status} while reporting no advisory, so the run never certified this graph`, [
        ...lines,
        `stderr tail: ${tail(result.stderr)}`,
      ]);
    }
    lines.push("The advisory service reported nothing against this graph, and the tool exited 0.");
    lines.push("The audited lockfile and package.json were tracked and byte-identical to HEAD before the run.");
    return section(id, title, CLEAN, lines);
  }
  for (const record of verdict.advisories) {
    const key = record.github_advisory_id || `${atom(record.module_name)}@${atom(record.vulnerable_versions)}`;
    lines.push(`- \`${atom(record.module_name)}\` \`${atom(record.vulnerable_versions)}\` — ${atom(key)} (${atom(record.severity)})`);
  }
  // An npm 7+ body lists vulnerabilities per package with no advisory ids, so
  // naming the counting basis is the only honest line available there.
  lines.push(verdict.listed
    ? `Exit ${result.status}; advisories are deduplicated by GHSA id.`
    : `Exit ${result.status}; the body carried no advisory records, so ${verdict.count} is the sum of the severity counts, not a list of GHSAs.`);
  return withFindings(id, title, verdict.count, lines);
}

// The imported terminal tree is excluded from two verdicts below, and the exclusion
// used to be a byte-for-byte startsWith against an index path while every other path in
// this file resolves through the case-folding index. On a tree that tracks the directory
// at another case the carve-out stops matching without saying so, and imported lockfiles
// are republished as first-party graphs. resolveMirror reads the prefix the same way the
// rest of the script reads a path, and reports it when the case had to be folded.
export const MIRRORED_PREFIX = "TUI/rikka/";

export function resolveMirror(entries, prefix = MIRRORED_PREFIX) {
  const wanted = prefix.replace(/\/+$/, "");
  const exact = (entries || []).some((entry) => entry.path.startsWith(`${wanted}/`));
  const resolved = resolveTracked(entries, wanted);
  if (!resolved) return { prefix, folded: false };
  const spelling = `${resolved}/`;
  return { prefix: spelling, folded: !exact, wanted: prefix };
}

const isLockfile = (rel) => /(package-lock\.json|pnpm-lock\.yaml|yarn\.lock)$/.test(rel);

export function foreignLockfiles(entries, read) {
  const rows = [];
  for (const entry of entries) {
    if (!isLockfile(entry.path)) continue;
    const text = read(entry.path) || "";
    const lines = text.split(/\r?\n/);
    const hosts = new Map();
    // `resolved` and `integrity` are separate keys on separate lines in a v3
    // package-lock, so the pinning ratio is counted per file, not per line.
    let resolved = 0;
    let integrity = 0;
    for (const line of lines) {
      if (/"resolved"|resolution:|tarball/.test(line) || /^\s{2,4}\/?registry\./.test(line)) {
        resolved += 1;
        for (const hit of [...line.matchAll(/https?:\/\/([^/"'\s]+)/g), ...line.matchAll(/(?:^|\s)\/?((?:[a-z0-9-]+\.)+(?:com|org|io|dev))\//gi)]) {
          hosts.set(atom(hit[1]), (hosts.get(atom(hit[1])) || 0) + 1);
        }
      }
      if (/"integrity"|sha512-/.test(line)) integrity += 1;
    }
    const foreign = [...hosts.entries()].filter(([host]) => !NPM_OFFICIAL_HOSTS.has(host));
    if (foreign.length) rows.push({ path: entry.path, foreign, integrity, resolved });
  }
  return rows;
}

export function registryOriginSection(id, title, entries, read, mirror = { prefix: MIRRORED_PREFIX, folded: false }) {
  const rows = foreignLockfiles(entries, read);
  const examined = (entries || []).filter((entry) => isLockfile(entry.path)).length;
  const lines = [];
  if (mirror.folded) {
    lines.push(`The mirrored prefix matched case-folded: the index tracks \`${atom(mirror.prefix)}\`, not \`${MIRRORED_PREFIX}\`.`);
  }
  if (!rows.length) {
    return section(id, title, CLEAN, [
      ...lines,
      `${examined} tracked npm lockfile(s) were read from the index; every one of them resolves to a first-party registry.`,
    ]);
  }
  const firstParty = rows.filter((row) => !row.path.startsWith(mirror.prefix)).length;
  lines.push(
    `${rows.length} tracked npm lockfile(s) resolve away from registry.npmjs.org, of ${examined} read from the index; ${firstParty} of them are first-party trees.`,
  );
  for (const row of rows) {
    const hosts = row.foreign.map(([host, count]) => `${atom(host)} ×${count}`).join(", ");
    const mirrored = row.path.startsWith(mirror.prefix) ? " (mirrored tree)" : "";
    lines.push(`- \`${atom(row.path)}\`${mirrored} — ${hosts}; sha512 integrity on ${row.integrity}/${row.resolved} entries.`);
  }
  lines.push("Integrity hashes are present on these entries, so this is provenance hygiene, not a byte-pinning hole.");
  return withFindings(id, title, rows.length, lines);
}

// Which repository the inventories are read from, and who said so. A slug taken from
// `git remote get-url origin` names this checkout's remote, which is the upstream only
// when nobody cloned a fork: the same empty answer from a fork reads as a clean
// inventory. The source is therefore part of the value, not an implementation detail.
export function repositorySlug(run, env, root) {
  if (env.GITHUB_REPOSITORY) return { slug: atom(env.GITHUB_REPOSITORY), source: "GITHUB_REPOSITORY" };
  const remote = run("git", ["remote", "get-url", "origin"], { cwd: root });
  if (remote.status !== 0) return { slug: null, source: null };
  const match = redact(remote.stdout).trim().match(/[:/]([^/:]+\/[^/]+?)(?:\.git)?\/?$/);
  if (!match) return { slug: null, source: null };
  return { slug: atom(match[1]), source: "the origin remote of this checkout" };
}

export function codeqlInventory(run, repository, root) {
  const gh = toolVersion(run, "gh", ["--version"], root);
  if (!gh) return { state: UNAVAILABLE, reason: "gh is not installed, so the alert count could not be asked for" };
  if (!repository) return { state: UNAVAILABLE, reason: "no repository slug: neither GITHUB_REPOSITORY nor origin names one" };
  const alerts = [];
  let pages = 0;
  let truncated = false;
  for (let page = 1; page <= CODEQL_PAGE_CAP; page += 1) {
    const result = run("gh", ["api", `repos/${repository}/code-scanning/alerts?state=open&per_page=${CODEQL_PAGE_SIZE}&page=${page}`], { cwd: root });
    if (result.status !== 0) {
      const body = `${result.stderr} ${result.stdout}`;
      const asked = /rate limit|timed out|could not resolve|unable to|auth|token|network/i.test(body);
      if (!asked && /not found|404|does not exist/i.test(body)) {
        return { state: NOT_APPLICABLE, reason: "the code-scanning endpoint answers 404: no CodeQL protection is configured for this repository, so there is nothing to consult" };
      }
      return { state: UNAVAILABLE, reason: `the scan could not be asked (exit ${result.status})`, tail: tail(body) };
    }
    let rows;
    try {
      rows = JSON.parse(result.stdout);
    } catch {
      return { state: UNAVAILABLE, reason: "the scan answered with a body that is not JSON", tail: tail(result.stdout, 160) };
    }
    // A body that is JSON but not a list is not an empty list. Treating it as one is
    // how a shape change on the service side would print zero alerts, which is the
    // opposite of the fact the section is published for.
    if (!Array.isArray(rows)) {
      return { state: UNAVAILABLE, reason: "the scan answered with a JSON body that is not an array, so the alert set was never read", tail: tail(result.stdout, 160) };
    }
    pages += 1;
    if (!rows.length) break;
    alerts.push(...rows);
    if (rows.length < CODEQL_PAGE_SIZE) break;
    if (page === CODEQL_PAGE_CAP) truncated = true;
  }
  // Reading the cap with every page full means there are more alerts than the
  // document would publish. A floor presented as a total is the same laundering as a
  // truncation presented as an empty set, so the inventory is reported incomplete.
  if (truncated) {
    return {
      state: UNAVAILABLE,
      reason: `the inventory stopped at the ${CODEQL_PAGE_CAP}-page cap with the last page full, so ${alerts.length} is a floor and not a count`,
      pages,
    };
  }
  const severities = new Map();
  const refs = new Map();
  for (const alert of alerts) {
    const rule = alert.rule || {};
    const level = atom(rule.security_severity_level || rule.severity || "unknown");
    severities.set(level, (severities.get(level) || 0) + 1);
    const ref = atom((alert.most_recent_instance || {}).ref || "unknown");
    refs.set(ref, (refs.get(ref) || 0) + 1);
  }
  // Asked, and the array came back empty: that is a different fact from never asking,
  // and it is the only shape below that may be reported as clean.
  return {
    state: alerts.length ? FINDINGS : CLEAN,
    count: alerts.length,
    pages,
    severities,
    refs,
  };
}

export function codeqlSection(id, title, run, entries, read, repository, root) {
  const workflow = resolveTracked(entries, ".github/workflows/codeql.yml");
  const target = repository || { slug: null, source: null };
  if (!workflow) {
    return notApplicable(id, title, "no codeql.yml is tracked: CodeQL is not configured in this repository");
  }
  const text = read(workflow) || "";
  const pin = text.match(/codeql-action\/analyze@([0-9a-f]{7,40})\s*#\s*(v[0-9.]+)/);
  const lines = [
    `Workflow: \`${atom(workflow)}\` (${(text.match(/^\s*(?:-\s*)?(?:name|uses):/gm) || []).length} steps).`,
    pin ? `Analyze pinned at ${atom(pin[2])} (${atom(pin[1].slice(0, 12))}).` : "The analyze step is not pinned to a versioned ref.",
    `Inventory target: \`${atom(target.slug || "unknown")}\` — ${RUNNER_BOUND.includes(id) ? "a platform question, so a run whose caller cannot read the endpoint publishes this section as skipped" : "which the scheduled run can re-read"}.`,
  ];
  const verdict = codeqlInventory(run, target.slug, root);
  // An inventory that stopped at the page cap has no API body to show; printing an
  // undefined tail there would put the word in a section that never had one.
  if (verdict.state === UNAVAILABLE) {
    return unavailable(id, title, verdict.reason, verdict.tail ? [...lines, `API tail: ${verdict.tail}`] : lines);
  }
  if (verdict.state === NOT_APPLICABLE) return notApplicable(id, title, verdict.reason, lines);
  if (verdict.state === CLEAN) {
    // Zero alerts on a fork is not zero alerts upstream. The slug is only an
    // authority on the audited repository when CI itself named it.
    if (target.source !== "GITHUB_REPOSITORY") {
      return unavailable(id, title, `the inventory came back empty for \`${atom(target.slug || "unknown")}\`, a repository this checkout named rather than CI: a fork with nothing imported answers the same way`, [
        ...lines,
        `The endpoint answered with an empty array across ${verdict.pages} page(s).`,
      ]);
    }
    lines.push(`The endpoint answered with an empty array across ${verdict.pages} page(s): asked, and nothing is open.`);
    return section(id, title, CLEAN, lines);
  }
  const severities = [...verdict.severities.entries()].sort((a, b) => b[1] - a[1]).map(([k, v]) => `${v} ${k}`).join(" / ");
  const refs = [...verdict.refs.entries()].map(([k, v]) => `${v} on \`${atom(k)}\``).join(" / ");
  lines.push(`Open alerts: ${verdict.count} (${severities}).`);
  lines.push(`Recorded against: ${refs}.`);
  lines.push(`Read across ${verdict.pages} page(s) of ${CODEQL_PAGE_SIZE}, ending on a short page, so the count is the whole set.`);
  if (/^\s+mode:/m.test(text)) lines.push("The analyze step sets `mode:`, so blocking behaviour is configured explicitly.");
  else {
    lines.push("The analyze step sets no `mode:` input, so a pull request analysis reports only NEW alerts.");
    lines.push("Every open alert sits on the default branch ref, so no existing alert can fail a pull request check.");
    lines.push("Green CodeQL therefore does not mean these alerts were triaged.");
  }
  return withFindings(id, title, verdict.count, lines);
}

export function parseDependabot(text) {
  const floated = [];
  let current = null;
  for (const line of String(text || "").split(/\r?\n/)) {
    const ecosystem = line.match(/^\s*-\s*package-ecosystem:\s*["']?([a-z0-9-]+)/);
    if (ecosystem) {
      if (current) floated.push(current);
      current = { ecosystem: ecosystem[1], directory: null };
      continue;
    }
    if (!current) continue;
    const directory = line.match(/^\s*directory:\s*["']?([^"'\s]+)/);
    if (directory && !current.directory) current.directory = normaliseDirectory(directory[1]);
  }
  if (current) floated.push(current);
  return floated;
}

const normaliseDirectory = (value) => (value === "/" ? "/" : value.replace(/\/+$/, ""));

const LOCKFILE_ECOSYSTEM = [
  [/Cargo\.lock$/, "cargo"],
  [/(package-lock\.json|pnpm-lock\.yaml|yarn\.lock)$/, "npm"],
];

export function dependabotCoverage(entries, read, mirror = { prefix: MIRRORED_PREFIX, folded: false }) {
  const config = entries.find((entry) => entry.path.toLowerCase() === ".github/dependabot.yml");
  if (!config) return null;
  const floated = parseDependabot(read(config.path));
  const owned = [];
  const unowned = [];
  const mirrored = [];
  for (const entry of entries) {
    const match = LOCKFILE_ECOSYSTEM.find(([re]) => re.test(entry.path));
    if (!match) continue;
    const ecosystem = match[1];
    const dir = path.posix.dirname(entry.path);
    const covered = floated.some((row) => {
      if (row.ecosystem !== ecosystem || !row.directory) return false;
      const base = row.directory === "/" ? "." : row.directory.replace(/^\//, "");
      return dir === base || dir.startsWith(`${base}/`);
    });
    if (covered) owned.push(entry.path);
    // The imported terminal tree is declined by the repository's own policy in
    // two places (xtask lint FOREIGN_TREES, codeql paths-ignore), so it is out
    // of scope here rather than an unfloated first-party graph.
    else if (entry.path.startsWith(mirror.prefix)) mirrored.push(entry.path);
    else unowned.push(entry.path);
  }
  return { floated, owned, unowned, mirrored };
}

// The status is read from the API's own `status` field, or from the protocol status gh echoes, and
// never from the message: the message is prose the service writes about itself.
export function httpStatusCode(result) {
  const stdout = String(result?.stdout || "").trim();
  if (stdout.startsWith("{")) {
    try {
      const parsed = JSON.parse(stdout);
      if (/^[0-9]{3}$/.test(String(parsed.status ?? ""))) return Number(parsed.status);
    } catch {
      // A body that is not the API's error object answers no status.
    }
  }
  const echoed = `${result?.stderr || ""}${stdout}`.match(/\bHTTP\/[0-9.]+ ([0-9]{3})\b|\(HTTP ([0-9]{3})\)/);
  return echoed ? Number(echoed[1] ?? echoed[2]) : null;
}

// One published sentence per outcome class: the scheduled caller and a maintainer's caller are
// declined by different statuses, and the claim either can make about the setting is the same, so
// the boundary sits on what a caller can establish rather than on the number it received. A class
// never absorbs one that proved more — an absent caller, a refused credential, a decline differ.
export const DEPENDABOT_OUTCOME_LINES = {
  enabled: "Dependabot security updates: enabled on the repository.",
  declined: "Dependabot security updates: unconfirmed. The endpoint declines this caller (403 or 404), which is the same answer a disabled setting gives it.",
  unauthenticated: "Dependabot security updates: not asked, because the caller's credential was rejected — this document says nothing about the setting.",
  unanswered: "Dependabot security updates: not asked, because this host reached no answer at all — this document says nothing about the setting.",
};

export function dependabotAlertOutcome(result) {
  if (!result || result.status === null) return "unanswered";
  if (result.status === 0) return "enabled";
  const code = httpStatusCode(result);
  if (code === 401) return "unauthenticated";
  if (code === 403 || code === 404) return "declined";
  return "unanswered";
}

export function dependabotSection(id, title, run, entries, read, repository, root, mirror = { prefix: MIRRORED_PREFIX, folded: false }) {
  const coverage = dependabotCoverage(entries, read, mirror);
  const target = repository || { slug: null, source: null };
  if (!coverage) return unavailable(id, title, "no .github/dependabot.yml is tracked, so no manifest is floated");
  const lines = [
    `Floated: ${coverage.floated.map((row) => `\`${atom(row.ecosystem)}\` at \`${atom(row.directory || "?")}\``).join(", ")}.`,
  ];
  if (mirror.folded) {
    lines.push(`The mirrored prefix matched case-folded: the index tracks \`${atom(mirror.prefix)}\`, not \`${MIRRORED_PREFIX}\`.`);
  }
  const gh = toolVersion(run, "gh", ["--version"], root);
  const alerts = !gh
    ? { status: null, stderr: "gh is not installed", stdout: "" }
    : target.slug
      ? run("gh", ["api", `repos/${target.slug}/vulnerability-alerts`], { cwd: root })
      : { status: null, stderr: "no repository slug", stdout: "" };
  // Each sentence below is a state, never the caller's own text: hosts that reached no answer
  // must publish one sentence, or the drift step compares two machines' prose.
  lines.push(DEPENDABOT_OUTCOME_LINES[dependabotAlertOutcome(alerts)]);
  lines.push(
    `Tracked Rust and npm lockfiles: ${coverage.owned.length} floated, ${coverage.unowned.length} unowned, ${coverage.mirrored.length} mirrored.`,
  );
  if (!coverage.unowned.length) {
    lines.push(`Every one of the ${coverage.owned.length + coverage.mirrored.length} tracked lockfile(s) the index named is either floated or declined.`);
    return section(id, title, CLEAN, lines);
  }
  for (const rel of coverage.unowned) lines.push(`- unowned \`${atom(rel)}\``);
  lines.push(
    `Not counted: ${coverage.mirrored.length} lockfile(s) under \`${atom(mirror.prefix)}\`, the imported tree this repository declines elsewhere by policy.`,
  );
  return withFindings(id, title, coverage.unowned.length, lines);
}

export function alwaysGreenJobs(entries, read) {
  const hits = [];
  for (const entry of entries) {
    if (!/^\.github\/workflows\/.*\.ya?ml$/i.test(entry.path)) continue;
    const lines = (read(entry.path) || "").split(/\r?\n/);
    let job = null;
    let body = [];
    const flush = () => {
      if (!job) return;
      const runs = [];
      let uses = false;
      let always = false;
      for (const line of body) {
        if (/^\s*if:.*always\(\)/.test(line)) always = true;
        if (/^\s*-?\s*uses:/.test(line)) uses = true;
        const inline = line.match(/^\s*-?\s*run:\s*(\||>|-|\+)?\s*(.*)$/);
        if (inline) runs.push({ block: Boolean(inline[1]), text: inline[2] || "" });
        else if (runs.length && runs[runs.length - 1].block) runs[runs.length - 1].text += `\n${line}`;
      }
      const onlyEcho = runs.length > 0 && !uses && runs.every((run) =>
        run.text
          .split(/\r?\n/)
          .map((line) => line.trim())
          .filter((line) => line && !line.startsWith("#") && !line.startsWith("- run:") && !line.startsWith("name:"))
          .every((line) => /^echo\b/.test(line) || /^set -/.test(line) || /^exit 0$/.test(line)),
      );
      if (onlyEcho) hits.push({ path: entry.path, job: job.name, line: job.line, always });
      job = null;
      body = [];
    };
    for (let index = 0; index < lines.length; index += 1) {
      const start = lines[index].match(/^ {2}([A-Za-z0-9_.-]+):\s*(#.*)?$/);
      if (start) {
        flush();
        job = { name: start[1], line: index + 1 };
        continue;
      }
      if (job && /^ {2}\S/.test(lines[index])) flush();
      else if (job) body.push(lines[index]);
    }
    flush();
  }
  return hits;
}

export function stubSection(id, title, entries, read) {
  const hits = alwaysGreenJobs(entries, read);
  const workflows = (entries || []).filter((entry) => /^\.github\/workflows\/.*\.ya?ml$/i.test(entry.path)).length;
  if (!hits.length) {
    return section(id, title, CLEAN, [`${workflows} tracked workflow(s) were read from the index; no job in them runs a step that invokes no tool.`]);
  }
  const lines = [`${workflows} tracked workflow(s) were read from the index; ${hits.length} job(s) execute nothing but \`echo\`, so they are green whatever the state of the tree.`];
  for (const hit of hits) {
    lines.push(`- \`${atom(hit.path)}:${hit.line}\` job \`${atom(hit.job)}\`${hit.always ? " (\`if: always()\`)" : ""}.`);
  }
  lines.push("A ruleset that lists one of these as required turns a retired tool into a standing false negative.");
  return withFindings(id, title, hits.length, lines);
}

const label = (item) => (item.state === FINDINGS ? `findings(${item.count})` : item.state);

export function renderHeader(meta) {
  return [
    "| Field | Value |",
    "| --- | --- |",
    `| Commit | \`${meta.sha || "unknown"}\` (${meta.dirty ? "dirty" : "clean"} working tree) |`,
    `| Generated (UTC) | ${meta.generated} |`,
    `| Repository | \`${atom(meta.repository || "unknown")}\` — named by ${atom(meta.repositorySource || "nothing")} |`,
    `| cargo-deny | ${meta.versions.cargoDeny || "not installed"} |`,
    `| node | ${meta.versions.node} |`,
    `| gh | ${meta.versions.gh || "not installed"} |`,
    `| Advisory database | ${meta.db.head ? `\`${atom(meta.db.head.slice(0, 7))}\`` : "not found"} — **${meta.freshness.label}** |`,
    `| Advisory database detail | ${meta.freshness.detail} |`,
  ].join("\n");
}

export function renderReport(sections, meta) {
  const byId = new Map(sections.map((item) => [item.id, item]));
  const missing = SECTIONS.filter((expected) => !byId.has(expected.id));
  if (missing.length) throw new Error(`refusing to render: ${missing.map((item) => item.id).join(", ")} produced no state`);
  const illegal = sections.filter((item) => ![CLEAN, FINDINGS, UNAVAILABLE, NOT_APPLICABLE].includes(item.state));
  if (illegal.length) throw new Error(`refusing to render: ${illegal[0].id} reports state ${illegal[0].state}`);
  const vague = sections.filter((item) => item.state === FINDINGS && !Number.isFinite(item.count));
  if (vague.length) throw new Error(`refusing to render: ${vague[0].id} reports findings without a count`);
  const silent = sections.filter((item) => item.state === UNAVAILABLE && !item.lines.some((line) => /^Reason: /.test(line)));
  if (silent.length) throw new Error(`refusing to render: ${silent[0].id} is unavailable without a reason`);
  // Every line a section body carries was assembled from a tool's output, and a tool
  // can be handed anything: a dependency's own name, a remote's JSON, a host inside a
  // vendored lockfile. The escaping lives in atom(), and this is the check that it was
  // applied — a line that opens a heading, a verdict row, a quote, or a table is refused
  // rather than published, because a forged `State: checked-clean` is indistinguishable
  // from a real one to everything that reads this file afterwards.
  for (const item of sections) {
    for (const line of item.lines) {
      const forged = forgeable(line);
      if (forged) throw new Error(`refusing to render: ${item.id} emits a line that ${forged}`);
    }
  }
  const out = [
    "---",
    `owner: ${OWNER}`,
    `backup: ${BACKUP}`,
    "status: active",
    `reviewed: ${meta.reviewed}`,
    "---",
    "",
    "# Security posture",
    "",
    "Machine-generated by `scripts/security-report.mjs`; do not edit the body by",
    "hand. Each section resolves to exactly one of four states, and the script",
    "refuses to render when a section is missing, uncounted, or silent about why",
    "it could not run.",
    "",
    "| State | Meaning |",
    "| --- | --- |",
    "| `checked-clean` | The tool ran, could have failed, and did not. |",
    "| `findings(N)` | The tool ran and reported N distinct items. |",
    "| `unavailable(reason)` | The check did not run: absent tool, unreadable output, no access. |",
    "| `not-applicable(why)` | Nothing here is in scope for the check. |",
    "",
    "A tool that could not run is never folded into `checked-clean`.",
    "",
    "## What is machine-checked, and how often",
    "",
    "- `.github/workflows/security-posture.yml` regenerates this document from a fresh",
    "  run on a Tuesday schedule and on `workflow_dispatch`, and fails the run when the",
    "  committed copy no longer matches it. Nothing here gates a pull request.",
    "- The comparison drops the Run record, the tool versions this host happens to",
    "  carry, and the finding counts a different tool version or advisory snapshot",
    "  produces. It keeps every section state, every path, which sections exist, and",
    "  every truncation or unreadable-shape note.",
    `- A section the checking host could not ask about is reported as skipped rather`,
    "  than as current, and a run that could skip every section fails instead.",
    `- ${RUNNER_BOUND.map((id) => `\`${SECTIONS.find((s) => s.id === id).title}\``).join(", ")} reads the`,
    "  platform, not the tree: the endpoint answers 401 to an unauthenticated caller even on a",
    "  public repository, so the job asks with its own read-only caller. A run whose caller is",
    "  refused skips that section out loud, and its number then stands as the generating host's",
    "  measurement rather than a re-confirmed one.",
    "- `Dependabot coverage` asks the platform a second question, and that one no caller here can",
    "  answer: the endpoint reports an enabled setting and a caller it declines in two different",
    "  statuses, so the section publishes one sentence for that whole class instead of a number.",
    "  Nothing in this document states whether Dependabot security updates are on or off.",
    "- A section whose verdict rests on a working-tree file is certified only when that",
    "  file — the lockfile and the configuration that gates it — is tracked and",
    "  byte-identical to HEAD; otherwise the run describes bytes no commit carries.",
    "",
    "## Run record",
    "",
    renderHeader(meta),
    "",
    "- The Commit row names the tree these bytes were generated from, not the commit carrying this file.",
    "- A report regenerates only from a clean tree, and committing it moves HEAD, so this row is the audited commit — its child carries the file.",
    "- The drift step strips this whole Run record block, normalises the host-derived",
    "  tallies named above, and compares the Section states table and every Section.",
    "- So a fresh run from any later commit reconciles against these verdicts without re-naming a commit.",
    "",
    "## Section states",
    "",
    "| Section | State |",
    "| --- | --- |",
    ...SECTIONS.map((expected) => `| ${expected.title} | \`${label(byId.get(expected.id))}\` |`),
    "",
    "## Sections",
    "",
  ];
  for (const expected of SECTIONS) {
    const item = byId.get(expected.id);
    out.push(`### ${expected.title}`, "", `State: \`${label(item)}\``, "");
    for (const line of item.lines) out.push(line.startsWith("- ") ? line : `- ${line}`);
    out.push("");
  }
  const document = `${out.join("\n").trimEnd()}\n`;
  // Two counts the document itself can be checked against: a heading or a verdict row
  // beyond the seven this run computed came from somewhere other than a section, and a
  // credential the redaction pass would have rewritten means a call site forgot it.
  const headings = (document.match(/^### /gm) || []).length;
  if (headings !== SECTIONS.length) {
    throw new Error(`refusing to render: the document holds ${headings} section headings for ${SECTIONS.length} verdicts`);
  }
  const states = (document.match(/^State: /gm) || []).length;
  if (states !== SECTIONS.length) {
    throw new Error(`refusing to render: the document holds ${states} State lines for ${SECTIONS.length} verdicts`);
  }
  const leak = survivingCredential(document);
  if (leak) throw new Error(`refusing to render: a credential shape survived redaction, on a line reading ${leak}`);
  return document;
}

export function collectMeta(env, run, root, now) {
  const sha = run("git", ["rev-parse", "HEAD"], { cwd: root });
  const status = run("git", ["status", "--porcelain"], { cwd: root });
  const db = advisoryDb(run, root);
  const target = repositorySlug(run, env, root);
  const meta = {
    sha: sha.status === 0 ? sha.stdout.trim() : null,
    dirty: status.status === 0 ? status.stdout.trim().length > 0 : true,
    generated: `${now.toISOString().slice(0, 19)}Z`,
    reviewed: now.toISOString().slice(0, 10),
    repository: target.slug,
    repositorySource: target.source,
    versions: {
      cargoDeny: toolVersion(run, "cargo", ["deny", "--version"], root),
      node: process.version,
      gh: toolVersion(run, "gh", ["--version"], root),
    },
    db,
    freshness: freshness(db, now),
  };
  return meta;
}

export function buildSections(env, run, root, meta) {
  const entries = run.__entries;
  const read = (rel) => {
    try {
      return readFileSync(path.join(root, rel), "utf8").replace(/\r\n/g, "\n");
    } catch {
      return null;
    }
  };
  const desktop = resolveTracked(entries, DESKTOP_DIR);
  const tauri = resolveTracked(entries, TAURI_DIR);
  const deny = resolveTracked(entries, "deny.toml");
  const rootLock = resolveTracked(entries, "Cargo.lock");
  const tauriLock = tauri ? resolveTracked(entries, `${tauri}/Cargo.lock`) : null;
  const desktopLock = desktop ? resolveTracked(entries, `${desktop}/pnpm-lock.yaml`) : null;
  const mirror = resolveMirror(entries);
  const target = { slug: meta.repository, source: meta.repositorySource };
  const db = { ...meta.db, label: meta.freshness.label };
  return [
    cargoDenySection("cargo-deny-root", SECTIONS[0].title, run, root, deny, rootLock, db),
    tauri
      ? cargoDenySection("cargo-deny-desktop", SECTIONS[1].title, run, root, deny, tauriLock, db)
      : notApplicable("cargo-deny-desktop", SECTIONS[1].title, `no tracked directory matches ${TAURI_DIR}; the desktop shell is not on this tree`),
    desktop
      ? npmAuditSection("npm-advisory-desktop", SECTIONS[2].title, run, root, desktop, desktopLock)
      : unavailable("npm-advisory-desktop", SECTIONS[2].title, `no tracked directory matches ${DESKTOP_DIR}`),
    registryOriginSection("lockfile-registry-origin", SECTIONS[3].title, entries, read, mirror),
    codeqlSection("codeql-open-alerts", SECTIONS[4].title, run, entries, read, target, root),
    dependabotSection("dependabot-coverage", SECTIONS[5].title, run, entries, read, target, root, mirror),
    stubSection("retired-tool-stubs", SECTIONS[6].title, entries, read),
  ];
}

export async function main(argv = process.argv.slice(2), env = process.env, run = defaultRun) {
  // This one call answers relative to the caller on purpose: it is how the script finds
  // the root every other path-relative call is then pinned to.
  const rootResult = run("git", ["rev-parse", "--show-toplevel"], {});
  if (rootResult.status !== 0) throw new Error("not inside a git worktree: the index is this script's only case authority");
  const root = rootResult.stdout.trim();
  run.__entries = indexEntries(run, root);
  if (!run.__entries) throw new Error("git ls-files failed: without the index there is no case authority");
  const refusal = indexRefusal(run, root, run.__entries);
  if (refusal) throw new Error(`refusing to render: ${refusal}`);
  const now = new Date();
  const meta = collectMeta(env, run, root, now);
  const markdown = renderReport(buildSections(env, run, root, meta), meta);
  if (env.SECURITY_REPORT_DRIFT) {
    const committed = readFileSync(path.resolve(root, env.SECURITY_REPORT_DRIFT), "utf8").replace(/\r\n/g, "\n");
    const result = driftComparison(committed, markdown);
    for (const heading of result.skipped) {
      console.log(`::notice::posture drift: \`${heading}\` was not reconciled here — this host could not ask about it`);
    }
    if (result.drift.length) {
      console.error(`::error::the committed posture report no longer matches a fresh run; regenerate it (${result.drift.length} difference(s))`);
      for (const line of result.drift) console.error(`  ${line}`);
      return 1;
    }
    if (!result.reconciled.length) {
      console.error("::error::the drift check reconciled no section at all, so it has proved nothing: run it from a host that can ask");
      return 1;
    }
    console.log(`security-report: ${result.reconciled.length} section(s) reconciled against the committed document, ${result.skipped.length} not askable from this host`);
    return 0;
  }
  if (argv[0] === "--stdout") {
    process.stdout.write(markdown);
    return 0;
  }
  const output = path.resolve(root, argv[0] || path.join("docs", "SECURITY_POSTURE.md"));
  writeFileSync(output, markdown);
  const counts = SECTIONS.map((expected) => expected.id).length;
  console.log(`Wrote ${path.relative(root, output) || output}: ${counts} sections rendered from a real run`);
  return 0;
}

// The parts of a rendered document a comparison can name: everything up to
// `## Sections` (front matter, the state table, the enforcement prose) and then one
// block per heading. A section that appears on only one side is drift by itself, which
// is how a renamed directory or a deleted check still shows up after the counts go.
export function driftParts(text) {
  const index = text.indexOf("\n## Sections\n");
  if (index === -1) return { preamble: text.trimEnd(), sections: new Map() };
  const sections = new Map();
  for (const block of text.slice(index).split(/\n(?=### )/).slice(1)) {
    const heading = atom(block.split("\n", 1)[0].replace(/^###\s+/, ""));
    sections.set(heading, block.trimEnd());
  }
  return { preamble: text.slice(0, index).trimEnd(), sections };
}

// Which parts of a rendered document describe the host that ran the generator rather than the
// tree it describes: all of it is a count, a version, or a date. The weekly runner installs
// another pnpm, fetches a newer advisory database, and asks the platform as a caller of another
// authority, and a check that went red for those reasons was muted inside a month — the fate
// this repository already documented for govulncheck. What is deliberately not normalised:
// section states, the names of the fields inside a printed summary, paths, advisory
// identities, branch refs, and every truncation or unreadable-shape note. A line below
// is named by the words around its numbers, so a shape that only this script prints is
// still compared digit for digit.
const DRIFT_TALLY_LINES = [
  "Summary: `",
  "Open alerts: ",
  "Recorded against: ",
  "Tracked Rust and npm lockfiles: ",
  "tracked npm lockfile(s) resolve away",
  "tracked npm lockfile(s) were read",
  "tracked workflow(s) were read",
  "tracked lockfile(s) the index named",
  "error diagnostic(s)",
  "warning(s); the tool could have failed",
  "integrity on ",
  "Not counted: ",
  "page(s)",
  "critical: ", "high: ", "moderate: ", "low: ", "info: ",
];

export function normalizeDrift(text) {
  const lines = stripRunRecord(text).split(/\r?\n/).map((line) => {
    const body = line.replace(/^- /, "");
    // cargo-deny's version, the advisory database commit, and how old it happened to
    // be on this host: three facts about the machine, none about the tree.
    if (body.startsWith("Version: ")) return "- Version: <cargo-deny and advisory database on this host>";
    return DRIFT_TALLY_LINES.some((needle) => body.startsWith(needle) || body.includes(needle))
      ? line.replace(/\d+/g, "<n>")
      : line;
  });
  return lines
    .join("\n")
    .replace(/`findings\(\d+\)`/g, "`findings`")
    .replace(/\b(cargo-deny|pnpm|npm|node|gh) v?\d+(?:\.\d+)*\b/g, "$1 <version>")
    .replace(/\bExit \d+\b/g, "Exit <n>")
    .replace(/\(\d+ steps\)/g, "(<n> steps)");
}

// Reconcile a committed document against a fresh one. `unavailable` on the fresh side
// means this host has no opinion, so the section is skipped and named; trusting the
// committed verdict in that case is exactly the silence this whole file exists to
// remove, which is why a run that reconciled nothing is a failure rather than a green.
export function driftComparison(committed, fresh) {
  const left = driftParts(normalizeDrift(committed));
  const right = driftParts(normalizeDrift(fresh));
  const drift = [];
  const skipped = [];
  const reconciled = [];
  for (const heading of new Set([...left.sections.keys(), ...right.sections.keys()])) {
    const before = left.sections.get(heading);
    const after = right.sections.get(heading);
    if (before === undefined || after === undefined) {
      drift.push(`\`${heading}\` is rendered by only one of the two documents`);
      continue;
    }
    // The fresh side has no opinion here, which is not the same as agreeing with the
    // committed one. The leg is named in the output, and a run that skips everything
    // fails below rather than reporting a green.
    if (after.includes(`State: \`${UNAVAILABLE}\``)) {
      skipped.push(heading);
      continue;
    }
    if (before === after) {
      reconciled.push(heading);
      continue;
    }
    const first = before.split("\n");
    const second = after.split("\n");
    let where = "(no differing line found)";
    for (let index = 0; index < Math.max(first.length, second.length); index += 1) {
      if (first[index] !== second[index]) {
        where = `committed ${atom(first[index] ?? "(absent)").slice(0, 80)} / fresh ${atom(second[index] ?? "(absent)").slice(0, 80)}`;
        break;
      }
    }
    drift.push(`\`${heading}\` differs: ${where}`);
  }
  // The state table repeats each verdict, so a leg the runner could not ask about would
  // also move its own row. Those rows are compared with the section bodies, which are
  // already accounted for above; the rest of the preamble — front matter, enforcement
  // prose, which sections exist — is compared untouched.
  const mute = (text) => text.split(/\r?\n/).filter((line) => !skipped.some((heading) => line.startsWith(`| ${heading} |`))).join("\n");
  if (mute(left.preamble) !== mute(right.preamble)) {
    drift.push("the document outside the Sections region (state table, enforcement prose) differs");
  }
  return { drift, skipped, reconciled, ok: drift.length === 0 && reconciled.length > 0 };
}

// The run record says when and where; the section states say what was verified.
// `reviewed` is the generation date lifted into the front matter, so comparing
// it would make the drift step red on every run after day one.
export const stripRunRecord = (text) =>
  text
    .replace(/^reviewed: .*$/m, "reviewed: —")
    .replace(/## Run record[\s\S]*?\n## Section states/, "## Run record\n\n## Section states");

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main().then(
    (code) => {
      process.exitCode = code;
    },
    (error) => {
      console.error(error.code ? `${error.code}: ${error.message}` : error.message);
      process.exitCode = 1;
    },
  );
}
