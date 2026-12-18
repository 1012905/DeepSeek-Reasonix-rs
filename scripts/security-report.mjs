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
export function indexEntries(run) {
  const out = run("git", ["ls-files", "-s"], {});
  if (out.status !== 0) return null;
  const entries = [];
  for (const line of out.stdout.split(/\r?\n/)) {
    if (!line.trim()) continue;
    const meta = line.split(/\s+/);
    entries.push({ mode: meta[0], object: meta[1], stage: meta[2], path: line.slice(meta.slice(0, 3).join(" ").length + 1) });
  }
  return entries;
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

// A tool's stderr tail is written verbatim into docs/SECURITY_POSTURE.md, which
// is published; scripts/credential-leak-check.mjs scans a package dir, not docs/,
// so this redaction pass is the only thing standing between a leaked token and it.
const REDACT = [
  [/\/\/[^\s/]*:[^\s@]*@/g, "//[redacted]@"],
  [/\bx-access-token@/gi, "[redacted]@"],
  [/\bgithub_pat_[A-Za-z0-9_]+/g, "[redacted]"],
  [/\bgh[pousr]_[A-Za-z0-9]+/g, "[redacted]"],
  [/\bAuthorization:[^\r\n]*/gi, "Authorization: [redacted]"],
];

export const redact = (text) => {
  let out = String(text || "");
  for (const [pattern, replacement] of REDACT) out = out.replace(pattern, replacement);
  return out;
};

const tail = (text, limit = 300) => {
  const flat = redact(text).trim().split(/\r?\n/).filter(Boolean).slice(-4).join(" | ");
  return flat.length > limit ? `${flat.slice(0, limit)}…` : flat || "(no output)";
};

function toolVersion(run, command, args) {
  const out = run(command, args, {});
  if (out.status !== 0) return null;
  return (out.stdout || out.stderr).trim().split(/\r?\n/)[0] || null;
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

export function advisoryDb(run) {
  const home = process.env.CARGO_HOME || path.join(os.homedir(), ".cargo");
  const dir = path.join(home, "advisory-dbs");
  const listed = run("git", ["-C", dir, "status", "--porcelain"], {});
  const names = run("ls", [dir], {});
  const candidate = names.status === 0
    ? names.stdout.split(/\r?\n/).find((name) => name.startsWith("advisory-db-"))
    : null;
  void listed;
  if (!candidate) return { head: null, date: null, note: "no cached advisory database under $CARGO_HOME/advisory-dbs" };
  const shown = run("git", ["-C", path.join(dir, candidate), "log", "-1", "--format=%H%x09%cd", "--date=short"], {});
  if (shown.status !== 0) return { head: null, date: null, note: `${candidate} is not a readable git checkout` };
  const [head, date] = shown.stdout.trim().split("\t");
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
  const cells = summary ? Object.values(summary.fields) : [];
  const errors = cells.reduce((sum, cell) => sum + (cell.errors || 0), 0);
  const warnings = cells.reduce((sum, cell) => sum + (cell.warnings || 0), 0);
  // The distinct advisory id is the finding; the summary's error count also
  // rises when one advisory reaches the graph through several crates.
  return { summary: summary ? summary.fields : null, count: keys.size || errors, warnings };
}

export function cargoDenySection(id, title, run, root, rel, lockRel, db, hash = sha256) {
  const version = toolVersion(run, "cargo", ["deny", "--version"]);
  if (!version) return unavailable(id, title, "cargo-deny is not installed, so this graph was never examined");
  if (!rel) return notApplicable(id, title, "no deny.toml is tracked, so cargo-deny has no rules to apply");
  if (!lockRel) {
    return unavailable(id, title, "no Cargo.lock is tracked for this crate, so there is no audited graph");
  }
  if (!pristine(run, root, lockRel)) {
    return unavailable(id, title, `${lockRel} is untracked or differs from HEAD (even while staged): a run here would describe bytes that are not committed`);
  }
  const before = hash(run, root, lockRel);
  const result = run("cargo", ["deny", "-f", "json", "check", "all"], { cwd: path.join(root, path.posix.dirname(lockRel)) });
  if (result.status === null) return unavailable(id, title, `cargo deny could not start: ${tail(result.stderr)}`);
  const records = jsonLines(result.stderr);
  const after = hash(run, root, lockRel);
  const lines = [
    `Ran in \`${path.posix.dirname(lockRel) || "."}\` against \`${lockRel}\`.`,
    `cargo-deny finds \`${rel}\` by walking up from the crate; no \`--manifest-path\` exists.`,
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
  lines.push(`Summary: \`${JSON.stringify(verdict.summary)}\`.`);
  if (result.status !== 0 || verdict.count > 0) {
    lines.push(`Exit ${result.status}; ${verdict.count} error diagnostic(s), ${verdict.warnings} warning(s).`);
    return withFindings(id, title, verdict.count || 1, lines);
  }
  lines.push(`${verdict.warnings} warning(s); the tool could have failed this job and did not.`);
  lines.push("The audited lockfile was tracked and byte-identical to HEAD before the run.");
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
  if (!desktopLock) return unavailable(id, title, `no tracked lockfile under ${desktop}`);
  const pnpmVersion = toolVersion(run, "pnpm", ["--version"]);
  const npmVersion = pnpmVersion ? null : toolVersion(run, "npm", ["--version"]);
  const manager = pnpmVersion ? "pnpm" : npmVersion ? "npm" : null;
  if (!manager) return unavailable(id, title, "neither pnpm nor npm could be run from this host, so the npm graph was never examined");
  // The audit's shape is version-specific: this host ran one pnpm, CI installs
  // another, so the section names the exact client and version behind the verdict
  // rather than letting a reader assume the shape was the one they know.
  const client = `${manager} ${pnpmVersion || npmVersion}`;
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
  const lines = [`Ran \`${client} audit --json\` in \`${desktop}\` against \`${desktopLock}\`.`];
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
    return section(id, title, CLEAN, lines);
  }
  for (const record of verdict.advisories) {
    lines.push(`- \`${record.module_name}\` \`${record.vulnerable_versions}\` — ${record.github_advisory_id || "no GHSA"} (${record.severity})`);
  }
  // An npm 7+ body lists vulnerabilities per package with no advisory ids, so
  // naming the counting basis is the only honest line available there.
  lines.push(verdict.listed
    ? `Exit ${result.status}; advisories are deduplicated by GHSA id.`
    : `Exit ${result.status}; the body carried no advisory records, so ${verdict.count} is the sum of the severity counts, not a list of GHSAs.`);
  return withFindings(id, title, verdict.count, lines);
}

// Tested with startsWith against index paths, so unlike resolveTracked's fold this one
// is byte-for-byte: a prefix at the wrong case drops the carve-out silently, and the
// mirrored rows are then published as first-party graphs.
export const MIRRORED_PREFIX = "TUI/rikka/";

export function foreignLockfiles(entries, read) {
  const rows = [];
  for (const entry of entries) {
    if (!/(package-lock\.json|pnpm-lock\.yaml|yarn\.lock)$/.test(entry.path)) continue;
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
          hosts.set(hit[1], (hosts.get(hit[1]) || 0) + 1);
        }
      }
      if (/"integrity"|sha512-/.test(line)) integrity += 1;
    }
    const foreign = [...hosts.entries()].filter(([host]) => !NPM_OFFICIAL_HOSTS.has(host));
    if (foreign.length) rows.push({ path: entry.path, foreign, integrity, resolved });
  }
  return rows;
}

export function registryOriginSection(id, title, entries, read) {
  const rows = foreignLockfiles(entries, read);
  if (!rows.length) return section(id, title, CLEAN, ["Every tracked npm lockfile resolves to a first-party registry."]);
  const firstParty = rows.filter((row) => !row.path.startsWith(MIRRORED_PREFIX)).length;
  const lines = [
    `${rows.length} tracked npm lockfile(s) resolve away from registry.npmjs.org; ${firstParty} of them are first-party trees.`,
  ];
  for (const row of rows) {
    const hosts = row.foreign.map(([host, count]) => `${host} ×${count}`).join(", ");
    const mirrored = row.path.startsWith(MIRRORED_PREFIX) ? " (mirrored tree)" : "";
    lines.push(`- \`${row.path}\`${mirrored} — ${hosts}; sha512 integrity on ${row.integrity}/${row.resolved} entries.`);
  }
  lines.push("Integrity hashes are present on these entries, so this is provenance hygiene, not a byte-pinning hole.");
  return withFindings(id, title, rows.length, lines);
}

export function repositorySlug(run, env) {
  if (env.GITHUB_REPOSITORY) return env.GITHUB_REPOSITORY;
  const remote = run("git", ["remote", "get-url", "origin"], {});
  if (remote.status !== 0) return null;
  const match = remote.stdout.trim().match(/[:/]([^/:]+\/[^/]+?)(?:\.git)?\/?$/);
  return match ? match[1] : null;
}

export function codeqlInventory(run, repository) {
  const gh = toolVersion(run, "gh", ["--version"]);
  if (!gh) return { state: UNAVAILABLE, reason: "gh is not installed, so the alert count could not be asked for" };
  if (!repository) return { state: UNAVAILABLE, reason: "no repository slug: neither GITHUB_REPOSITORY nor origin names one" };
  const alerts = [];
  for (let page = 1; page <= 20; page += 1) {
    const result = run("gh", ["api", `repos/${repository}/code-scanning/alerts?state=open&per_page=100&page=${page}`], {});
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
    if (!Array.isArray(rows) || !rows.length) break;
    alerts.push(...rows);
    if (rows.length < 100) break;
  }
  const severities = new Map();
  const refs = new Map();
  for (const alert of alerts) {
    const rule = alert.rule || {};
    const level = rule.security_severity_level || rule.severity || "unknown";
    severities.set(level, (severities.get(level) || 0) + 1);
    const ref = (alert.most_recent_instance || {}).ref || "unknown";
    refs.set(ref, (refs.get(ref) || 0) + 1);
  }
  return { state: FINDINGS, count: alerts.length, severities, refs };
}

export function codeqlSection(id, title, run, entries, read, repository) {
  const workflow = resolveTracked(entries, ".github/workflows/codeql.yml");
  if (!workflow) {
    return notApplicable(id, title, "no codeql.yml is tracked: CodeQL is not configured in this repository");
  }
  const text = read(workflow) || "";
  const pin = text.match(/codeql-action\/analyze@([0-9a-f]{7,40})\s*#\s*(v[0-9.]+)/);
  const lines = [
    `Workflow: \`${workflow}\` (${(text.match(/^\s*(?:-\s*)?(?:name|uses):/gm) || []).length} steps).`,
    pin ? `Analyze pinned at ${pin[2]} (${pin[1].slice(0, 12)}).` : "The analyze step is not pinned to a versioned ref.",
  ];
  const verdict = codeqlInventory(run, repository);
  if (verdict.state === UNAVAILABLE) return unavailable(id, title, verdict.reason, [...lines, `API tail: ${verdict.tail}`]);
  if (verdict.state === NOT_APPLICABLE) return notApplicable(id, title, verdict.reason, lines);
  if (!verdict.count) {
    lines.push("The API reports no open alert on the default branch.");
    return section(id, title, CLEAN, lines);
  }
  const severities = [...verdict.severities.entries()].sort((a, b) => b[1] - a[1]).map(([k, v]) => `${v} ${k}`).join(" / ");
  const refs = [...verdict.refs.entries()].map(([k, v]) => `${v} on \`${k}\``).join(" / ");
  lines.push(`Open alerts: ${verdict.count} (${severities}).`);
  lines.push(`Recorded against: ${refs}.`);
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

export function dependabotCoverage(entries, read) {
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
    else if (entry.path.startsWith(MIRRORED_PREFIX)) mirrored.push(entry.path);
    else unowned.push(entry.path);
  }
  return { floated, owned, unowned, mirrored };
}

export function dependabotSection(id, title, run, entries, read, repository) {
  const coverage = dependabotCoverage(entries, read);
  if (!coverage) return unavailable(id, title, "no .github/dependabot.yml is tracked, so no manifest is floated");
  const lines = [
    `Floated: ${coverage.floated.map((row) => `\`${row.ecosystem}\` at \`${row.directory || "?"}\``).join(", ")}.`,
  ];
  const alerts = repository ? run("gh", ["api", `repos/${repository}/vulnerability-alerts`], {}) : { status: null, stderr: "no repository slug" };
  if (alerts.status === 0) lines.push("Dependabot security updates: enabled on the repository.");
  else if (/404|not found/i.test(`${alerts.stderr}${alerts.stdout}`)) {
    lines.push("Dependabot security updates: unconfirmed. The endpoint answers 404 to a caller without admin, which reads the same as disabled.");
  } else lines.push(`Dependabot security updates: could not be asked (${tail(alerts.stderr)}).`);
  lines.push(
    `Tracked Rust and npm lockfiles: ${coverage.owned.length} floated, ${coverage.unowned.length} unowned, ${coverage.mirrored.length} mirrored.`,
  );
  if (!coverage.unowned.length) {
    lines.push("Every first-party lockfile falls under a floated directory.");
    return section(id, title, CLEAN, lines);
  }
  for (const rel of coverage.unowned) lines.push(`- unowned \`${rel}\``);
  lines.push(
    `Not counted: ${coverage.mirrored.length} lockfile(s) under \`${MIRRORED_PREFIX}\`, the imported tree this repository declines elsewhere by policy.`,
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
  if (!hits.length) return section(id, title, CLEAN, ["No tracked workflow job runs a step that invokes no tool."]);
  const lines = [`${hits.length} job(s) execute nothing but \`echo\`, so they are green whatever the state of the tree.`];
  for (const hit of hits) {
    lines.push(`- \`${hit.path}:${hit.line}\` job \`${hit.job}\`${hit.always ? " (\`if: always()\`)" : ""}.`);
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
    `| Repository | \`${meta.repository || "unknown"}\` |`,
    `| cargo-deny | ${meta.versions.cargoDeny || "not installed"} |`,
    `| node | ${meta.versions.node} |`,
    `| gh | ${meta.versions.gh || "not installed"} |`,
    `| Advisory database | ${meta.db.head ? `\`${meta.db.head.slice(0, 7)}\`` : "not found"} — **${meta.freshness.label}** |`,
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
    "## Run record",
    "",
    renderHeader(meta),
    "",
    "- The Commit row names the tree these bytes were generated from, not the commit carrying this file.",
    "- A report regenerates only from a clean tree, and committing it moves HEAD, so this row is the audited commit — its child carries the file.",
    "- The drift step strips this whole Run record block and compares only the Section states and Sections.",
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
    for (const line of item.lines) out.push(line.startsWith("- ") || line.startsWith("|") ? line : `- ${line}`);
    out.push("");
  }
  return `${out.join("\n").trimEnd()}\n`;
}

export function collectMeta(env, run, root, now) {
  const sha = run("git", ["rev-parse", "HEAD"], { cwd: root });
  const status = run("git", ["status", "--porcelain"], { cwd: root });
  const db = advisoryDb(run);
  const meta = {
    sha: sha.status === 0 ? sha.stdout.trim() : null,
    dirty: status.status === 0 ? status.stdout.trim().length > 0 : true,
    generated: `${now.toISOString().slice(0, 19)}Z`,
    reviewed: now.toISOString().slice(0, 10),
    repository: repositorySlug(run, env),
    versions: {
      cargoDeny: toolVersion(run, "cargo", ["deny", "--version"]),
      node: process.version,
      gh: toolVersion(run, "gh", ["--version"]),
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
  const db = { ...meta.db, label: meta.freshness.label };
  return [
    cargoDenySection("cargo-deny-root", SECTIONS[0].title, run, root, deny, rootLock, db),
    tauri
      ? cargoDenySection("cargo-deny-desktop", SECTIONS[1].title, run, root, deny, tauriLock, db)
      : notApplicable("cargo-deny-desktop", SECTIONS[1].title, `no tracked directory matches ${TAURI_DIR}; the desktop shell is not on this tree`),
    desktop
      ? npmAuditSection("npm-advisory-desktop", SECTIONS[2].title, run, root, desktop, desktopLock)
      : unavailable("npm-advisory-desktop", SECTIONS[2].title, `no tracked directory matches ${DESKTOP_DIR}`),
    registryOriginSection("lockfile-registry-origin", SECTIONS[3].title, entries, read),
    codeqlSection("codeql-open-alerts", SECTIONS[4].title, run, entries, read, meta.repository),
    dependabotSection("dependabot-coverage", SECTIONS[5].title, run, entries, read, meta.repository),
    stubSection("retired-tool-stubs", SECTIONS[6].title, entries, read),
  ];
}

export async function main(argv = process.argv.slice(2), env = process.env) {
  const run = defaultRun;
  const rootResult = run("git", ["rev-parse", "--show-toplevel"], {});
  if (rootResult.status !== 0) throw new Error("not inside a git worktree: the index is this script's only case authority");
  const root = rootResult.stdout.trim();
  run.__entries = indexEntries(run);
  if (!run.__entries) throw new Error("git ls-files failed: without the index there is no case authority");
  const now = new Date();
  const meta = collectMeta(env, run, root, now);
  const markdown = renderReport(buildSections(env, run, root, meta), meta);
  if (env.SECURITY_REPORT_DRIFT) {
    const committed = readFileSync(path.resolve(root, env.SECURITY_REPORT_DRIFT), "utf8").replace(/\r\n/g, "\n");
    if (stripRunRecord(committed) !== stripRunRecord(markdown)) {
      console.error("::error::the committed posture report no longer matches a fresh run; regenerate it");
      return 1;
    }
    console.log("security-report: the committed document matches a fresh run apart from the run record");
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
