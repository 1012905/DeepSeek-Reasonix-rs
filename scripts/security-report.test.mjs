import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { test } from "node:test";
import {
  CLEAN,
  FINDINGS,
  NOT_APPLICABLE,
  SECTIONS,
  UNAVAILABLE,
  alwaysGreenJobs,
  attemptShell,
  auditVerdict,
  cargoDenySection,
  codeqlInventory,
  codeqlSection,
  collectMeta,
  dependabotCoverage,
  dependabotSection,
  denyVerdict,
  foreignLockfiles,
  freshness,
  indexEntries,
  npmAuditSection,
  parseDependabot,
  quote,
  redact,
  registryOriginSection,
  renderHeader,
  renderReport,
  resolveTracked,
  section,
  stubSection,
  stripRunRecord,
} from "./security-report.mjs";

const quiet = { status: 0, stdout: "", stderr: "" };
const denyVersion = { status: 0, stdout: "cargo-deny 0.22.3" + String.fromCharCode(10), stderr: "" };

// Each handler is [pattern, result]: the first whose pattern appears in
// `<command> <args>` answers, so a call the script should not make falls
// through to the loud default rather than passing unnoticed.
function runner(handlers) {
  const calls = [];
  const run = (command, args = [], options = {}) => {
    const key = `${command} ${(args || []).join(" ")}`;
    calls.push(key);
    for (const [pattern, result] of handlers) {
      if (pattern.test(key)) return typeof result === "function" ? result(command, args, options) : result;
    }
    return { status: 99, stdout: "", stderr: `stub has no handler for: ${key}` };
  };
  run.calls = calls;
  return run;
}

const denyDiagnostic = (code, severity, span) =>
  JSON.stringify({ type: "diagnostic", fields: { code, severity, message: `${code} ${span}`, labels: [{ span, message: "l" }] } });

const denySummary = (errors) =>
  JSON.stringify({ type: "summary", fields: { advisories: { errors, warnings: 0 }, bans: { errors: 0, warnings: 0 }, licenses: { errors: 0, warnings: 0 }, sources: { errors: 0, warnings: 0 } } });

const denyRun = (stderr, status = 0) => ({ status, stdout: "", stderr });

const denyHandlers = (extra = []) => [
  // The caller's overrides win, so a test can replace the run and keep the rest.
  ...extra,
  [/^cargo deny --version/, denyVersion],
  [/^git ls-files --error-unmatch/, quiet],
  [/^git diff HEAD --quiet/, quiet],
  [/^git status --porcelain/, quiet],
];

const DB = { head: "d1dd20eee77ca1ca60ed63d7bc9c0d1db691e284", date: "2026-12-18", label: "fresh" };

const meta = (over = {}) => ({
  sha: "d5624dfd623f3cc01ee611e8409ab7adb6442ac1",
  dirty: false,
  generated: "2026-12-18T12:00:00Z",
  reviewed: "2026-12-18",
  repository: "1012905/DeepSeek-Reasonix-rs",
  versions: { cargoDeny: "cargo-deny 0.22.3", node: "v24.0.0", gh: "gh version 2.104.0" },
  db: DB,
  freshness: { label: "fresh", detail: "2026-12-18, 0 day(s) old" },
  ...over,
});

const fullSections = () =>
  SECTIONS.map((expected) => section(expected.id, expected.title, CLEAN, ["Ran."]));

const titled = (id, state, over = {}) => section(id, "t", state, over.lines || ["Ran."], over.count ?? null);

test("exit 0 without the tool's machine-readable summary is unavailable, not clean", () => {
  // A real cargo-deny prints its human channel to stderr; the JSON summary on
  // the machine channel is the only proof the checks actually ran.
  const run = runner(denyHandlers([[/^cargo deny -f json check all/, denyRun("warning: everything looks great")]]));
  const result = cargoDenySection("cargo-deny-root", "t", run, "/repo", "deny.toml", "Cargo.lock", DB);
  assert.equal(result.state, UNAVAILABLE, `expected unavailable, got ${result.state}`);
  assert.match(result.lines.join(" "), /no machine-readable summary/, "a silent zero-exit must name its reason");
  assert.ok(!result.lines.join(" ").includes("checked-clean"), "unavailable must not carry clean wording");
});

test("a missing cargo-deny binary is unavailable even though nothing failed", () => {
  const run = runner([[/^cargo deny --version/, { status: 101, stdout: "", stderr: "no such command" }]]);
  const result = cargoDenySection("cargo-deny-root", "t", run, "/repo", "deny.toml", "Cargo.lock", DB);
  assert.equal(result.state, UNAVAILABLE);
  assert.match(result.lines.join(" "), /not installed/);
});

test("exit 1 with injected advisories renders findings, deduplicated by advisory id", () => {
  const stderr = [
    denyDiagnostic("advisory", "error", "RUSTSEC-2026-0001"),
    denyDiagnostic("advisory", "error", "RUSTSEC-2026-0001"),
    denyDiagnostic("advisory", "error", "RUSTSEC-2026-0042"),
    denySummary(3),
  ].join("\n");
  const run = runner(denyHandlers([[/^cargo deny -f json check all/, denyRun(stderr, 1)]]));
  const result = cargoDenySection("cargo-deny-root", "t", run, "/repo", "deny.toml", "Cargo.lock", DB);
  assert.equal(result.state, FINDINGS, `expected findings, got ${result.state}`);
  assert.equal(result.count, 2, "one advisory reaching two crates is one finding, not two");
  assert.match(result.lines.join(" "), /Exit 1/);
});

test("warnings alone never become findings, and errors never vanish from the summary", () => {
  const verdict = denyVerdict(JSON.parse(`[${[denyDiagnostic("duplicate", "warning", "1.2.3"), denySummary(0)].join(",")}]`));
  assert.equal(verdict.count, 0, "a warning-severity diagnostic is not an advisory finding");
  assert.equal(verdict.warnings, 0);
  const summaryOnly = denyVerdict(JSON.parse(`[${[denySummary(4)].join(",")}]`));
  assert.equal(summaryOnly.count, 4, "an error count with no parseable labels still counts");
});

test("a src-tauri Cargo.lock that differs from HEAD refuses checked-clean", () => {
  const run = runner(denyHandlers([
    [/^cargo deny -f json check all/, denyRun(denySummary(0))],
    [/^git diff HEAD --quiet/, { status: 1, stdout: "", stderr: "" }],
  ]));
  const result = cargoDenySection("cargo-deny-desktop", "t", run, "/repo", "deny.toml", "GUI/desktop-tauri/src-tauri/Cargo.lock", DB);
  assert.notEqual(result.state, CLEAN, "a run over uncommitted bytes is not a verdict on the shipped graph");
  assert.equal(result.state, UNAVAILABLE);
  assert.match(result.lines.join(" "), /differs from HEAD/);
});

test("a staged, uncommitted lockfile edit is invisible to the index diff but caught against HEAD", () => {
  // The mutation pin for the pristine() rewrite: it compares to HEAD, not the
  // index. A real git repo with a staged-only change is the only way to prove the
  // difference — a hand-stubbed runner can be kept green by reordering handlers.
  const root = mkdtempSync(path.join(os.tmpdir(), "secreport-"));
  const git = (...args) => spawnSync("git", ["-c", "commit.gpgsign=false", ...args], { cwd: root, encoding: "utf8" });
  try {
    git("init", "-q");
    git("config", "user.email", "seed@example.invalid");
    git("config", "user.name", "seed");
    writeFileSync(path.join(root, "Cargo.lock"), "version = 3\n[[package]]\n");
    git("add", "Cargo.lock");
    git("commit", "-q", "-m", "seed lockfile");
    // Stage a new graph and leave it uncommitted: the worktree then equals the
    // index, so a worktree-vs-index diff reports clean, yet HEAD differs.
    writeFileSync(path.join(root, "Cargo.lock"), "version = 4\n[[package]]\n");
    git("add", "Cargo.lock");
    assert.equal(git("diff", "--quiet").status, 0, "harness: worktree matches the index");
    assert.notEqual(git("diff", "HEAD", "--quiet").status, 0, "harness: HEAD does not match the worktree");

    const cargo = (command, args) => {
      if (command === "cargo" && args[0] === "deny" && args.includes("check")) return { status: 0, stdout: "", stderr: denySummary(0) };
      if (command === "cargo" && args[0] === "deny") return { status: 0, stdout: "cargo-deny 0.22.3\n", stderr: "" };
      return { status: 0, stdout: "", stderr: "" };
    };
    const run = (command, args, options) =>
      command === "git"
        ? (() => {
            const s = spawnSync(command, args, { encoding: "utf8", windowsHide: true, ...options });
            return { status: s.status, stdout: s.stdout || "", stderr: s.stderr || "" };
          })()
        : cargo(command, args);

    const result = cargoDenySection("cargo-deny-root", "t", run, root, "deny.toml", "Cargo.lock", DB);
    assert.notEqual(result.state, CLEAN, "a staged lockfile no commit produced must never be certified clean");
    assert.equal(result.state, UNAVAILABLE);
    assert.match(result.lines.join(" "), /differs from HEAD/);
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("cargo deny rewriting the lockfile it audited is unavailable, not clean", () => {
  const hashes = ["aaaa", "bbbb"];
  const run = runner(denyHandlers([[/^cargo deny -f json check all/, denyRun(denySummary(0))]]));
  const result = cargoDenySection("cargo-deny-desktop", "t", run, "/repo", "deny.toml", "src-tauri/Cargo.lock", DB, () => hashes.shift());
  assert.notEqual(result.state, CLEAN, "a graph the tool edited was never the graph that ships");
  assert.match(result.lines.join(" "), /rewrote the lockfile/);
});

test("a missing advisory database date renders unknown freshness rather than assumed fresh", () => {
  const now = new Date("2026-12-18T12:00:00Z");
  const missing = freshness({ head: null, date: null, note: "no cached advisory database under $CARGO_HOME/advisory-dbs" }, now);
  assert.equal(missing.label, "unknown", `expected unknown, got ${missing.label}`);
  assert.match(missing.detail, /no cached advisory database/);
  assert.equal(freshness({ head: "abc", date: "2026-11-01" }, now).label, "stale", "a 47-day-old database must not read as current");
  assert.equal(freshness({ head: "abc", date: "2026-12-17" }, now).label, "fresh");
  const header = renderHeader(meta({ db: { head: null, date: null }, freshness: missing }));
  assert.match(header, /unknown/, "the header must print the unknown label");
  assert.doesNotMatch(header, /\*\*fresh\*\*/, "a database with no date must never be presented as fresh");
});

test("the run record names the tree state affirmatively", () => {
  const header = renderHeader(meta({ dirty: true }));
  assert.match(header, /\(dirty working tree\)/, "the reader must see that the run is not reproducible from the commit");
  assert.match(renderHeader(meta()), /\(clean working tree\)/, "a clean tree must carry a positive clean flag, not a silent omission");
});

test("dropping a section makes the render fail instead of publishing a shorter report", () => {
  assert.throws(() => renderReport(fullSections().slice(0, 6), meta()), /refusing to render: retired-tool-stubs produced no state/);
  assert.throws(() => renderReport([titled("cargo-deny-root", FINDINGS), ...fullSections().slice(1)], meta()), /reports findings without a count/);
  assert.throws(() => renderReport([titled("cargo-deny-root", UNAVAILABLE, { lines: [] }), ...fullSections().slice(1)], meta()), /is unavailable without a reason/);
  assert.throws(() => renderReport([titled("cargo-deny-root", "probably-clean"), ...fullSections().slice(1)], meta()), /reports state probably-clean/);
  const rendered = renderReport(fullSections(), meta());
  for (const expected of SECTIONS) assert.ok(rendered.includes(`### ${expected.title}`), `${expected.title} missing from the document`);
});

test("an unreachable code API distinguishes could-not-ask from no-protection", () => {
  const unreachable = runner([
    [/^gh --version/, { status: 0, stdout: "gh version 2.104.0", stderr: "" }],
    [/^gh api/, { status: 1, stdout: "", stderr: "Post \"https://api.github.com/graphql\": dial tcp: lookup api.github.com: no such host" }],
  ]);
  const asked = codeqlInventory(unreachable, "1012905/DeepSeek-Reasonix-rs");
  assert.equal(asked.state, UNAVAILABLE, "a failed request is not evidence that the scan is clean");
  assert.match(asked.reason, /could not be asked/);

  const absent = runner([
    [/^gh --version/, { status: 0, stdout: "gh version 2.104.0", stderr: "" }],
    [/^gh api/, { status: 1, stdout: "", stderr: "gh: Not Found (HTTP 404)" }],
  ]);
  const protection = codeqlInventory(absent, "1012905/DeepSeek-Reasonix-rs");
  assert.equal(protection.state, NOT_APPLICABLE, "a repository with no code scanning is a different fact from a failed query");
  assert.match(protection.reason, /no CodeQL protection is configured/);

  const toolless = runner([[/^gh --version/, { status: null, stdout: "", stderr: "spawnSync gh ENOENT" }]]);
  assert.match(codeqlInventory(toolless, "o/r").reason, /not installed/);

  const entries = [{ path: ".github/workflows/codeql.yml" }];
  const read = () => "uses: github/codeql-action/analyze@abc123def # v4.39.5\n";
  const rendered = codeqlSection("codeql-open-alerts", "t", unreachable, entries, read, "1012905/DeepSeek-Reasonix-rs");
  assert.equal(rendered.state, UNAVAILABLE);
  assert.match(rendered.lines.join(" "), /API tail:/, "the stderr tail must reach the document");
});

test("CodeQL severities sort by count while refs keep first-seen order", () => {
  // Two orderings the report publishes: severities sort count-descending, refs
  // stay in insertion order. They disagree (high is seen last yet leads), so a
  // mutation that re-sorts or randomises either column flips an assertion here.
  const alerts = [
    { rule: { security_severity_level: "low" }, most_recent_instance: { ref: "refs/heads/release" } },
    { rule: { security_severity_level: "moderate" }, most_recent_instance: { ref: "refs/heads/release" } },
    { rule: { security_severity_level: "moderate" }, most_recent_instance: { ref: "refs/heads/main" } },
    { rule: { security_severity_level: "moderate" }, most_recent_instance: { ref: "refs/heads/main" } },
    { rule: { security_severity_level: "high" }, most_recent_instance: { ref: "refs/heads/main" } },
    { rule: { security_severity_level: "high" }, most_recent_instance: { ref: "refs/heads/main" } },
    { rule: { security_severity_level: "high" }, most_recent_instance: { ref: "refs/heads/main" } },
    { rule: { security_severity_level: "high" }, most_recent_instance: { ref: "refs/heads/main" } },
    { rule: { security_severity_level: "high" }, most_recent_instance: { ref: "refs/heads/main" } },
  ];
  const body = JSON.stringify(alerts);
  const run = runner([
    [/^gh --version/, { status: 0, stdout: "gh version 2.104.0", stderr: "" }],
    [/^gh api/, { status: 0, stdout: body, stderr: "" }],
  ]);
  const rendered = codeqlSection("codeql-open-alerts", "t", run, [{ path: ".github/workflows/codeql.yml" }], () => "uses: github/codeql-action/analyze@abc123def # v4.39.5\n", "o/r");
  assert.ok(rendered.lines.includes("Open alerts: 9 (5 high / 3 moderate / 1 low)."), `severity column must be count-sorted, saw: ${rendered.lines.find((l) => l.startsWith("Open alerts"))}`);
  assert.ok(rendered.lines.includes("Recorded against: 2 on `refs/heads/release` / 7 on `refs/heads/main`."), `ref column must keep first-seen order, saw: ${rendered.lines.find((l) => l.startsWith("Recorded against"))}`);
});

test("paths resolve case-insensitively against the index, never against the filesystem", () => {
  // core.ignorecase=true on this host makes fs.existsSync("core/…") succeed on a
  // tree that tracks "Core/…", so only the index can decide which spelling ships.
  const renamed = [
    { path: "Core/crates/cli" },
    { path: "GUI/desktop-tauri/pnpm-lock.yaml" },
    { path: "GUI/desktop-tauri/src-tauri/Cargo.lock" },
    { path: "TUI/rikka/Cargo.lock" },
    { path: "deny.toml" },
    { path: "Cargo.lock" },
  ];
  assert.equal(resolveTracked(renamed, "gui/desktop-tauri/src-tauri"), "GUI/desktop-tauri/src-tauri");
  assert.equal(resolveTracked(renamed, "GUI/DESKTOP-TAURI/src-tauri"), "GUI/desktop-tauri/src-tauri");
  assert.equal(resolveTracked(renamed, "core/crates"), "Core/crates");
  assert.equal(resolveTracked(renamed, "workers/remote"), null, "an untracked prefix must not resolve");
  const lowercase = [{ path: "gui/desktop-tauri/src-tauri/Cargo.lock" }];
  assert.equal(resolveTracked(lowercase, "gui/desktop-tauri/src-tauri"), "gui/desktop-tauri/src-tauri");
  const parsed = indexEntries(runner([[/^git ls-files -s/, { status: 0, stdout: "100644 abc 0\tCore/crates/cli/main.rs", stderr: "" }]]));
  assert.equal(parsed[0].path, "Core/crates/cli/main.rs", "an index path containing a tab must survive parsing");
});

test("an npm audit that cannot produce a report is unavailable, not zero findings", () => {
  const network = runner([
    [/^pnpm --version/, { status: 0, stdout: "10.0.0", stderr: "" }],
    [/^pnpm audit/, { status: 1, stdout: "", stderr: "ERR_PNPM_AUDIT_FAILED 500 Internal Server Error" }],
  ]);
  const result = npmAuditSection("npm-advisory-desktop", "t", network, "/repo", "GUI/desktop-tauri", "GUI/desktop-tauri/pnpm-lock.yaml");
  assert.equal(result.state, UNAVAILABLE, "a failed audit must not be read as a clean dependency tree");
  assert.match(result.lines.join(" "), /stderr tail:.*ERR_PNPM_AUDIT_FAILED/);

  const clean = runner([
    [/^pnpm --version/, { status: 0, stdout: "10.0.0", stderr: "" }],
    [/^pnpm audit/, { status: 0, stdout: JSON.stringify({ advisories: {}, metadata: { vulnerabilities: { info: 0, low: 0, moderate: 0, high: 0, critical: 0 } } }), stderr: "" }],
  ]);
  assert.equal(npmAuditSection("npm-advisory-desktop", "t", clean, "/repo", "GUI/desktop-tauri", "lock").state, CLEAN);
});

test("an audit that fails while reporting nothing is never certified clean", () => {
  // Exit status is part of the clean gate: a tool that failed and printed an
  // empty vulnerability map has not certified anything.
  const failed = runner([
    [/^pnpm --version/, { status: 0, stdout: "12.10.1", stderr: "" }],
    [/^pnpm audit/, { status: 1, stdout: JSON.stringify({ advisories: {}, metadata: { vulnerabilities: {} } }), stderr: "ERR_PNPM_AUDIT 500" }],
  ]);
  const result = npmAuditSection("npm-advisory-desktop", "t", failed, "/repo", "GUI/desktop-tauri", "lock");
  assert.notEqual(result.state, CLEAN, "a non-zero audit is not a clean dependency graph");
  assert.equal(result.state, UNAVAILABLE);
  assert.match(result.lines.join(" "), /exited 1 while reporting no advisory/);

  const zero = runner([
    [/^pnpm --version/, { status: 0, stdout: "12.10.1", stderr: "" }],
    [/^pnpm audit/, { status: 0, stdout: JSON.stringify({ advisories: {}, metadata: { vulnerabilities: {} } }), stderr: "" }],
  ]);
  assert.equal(npmAuditSection("npm-advisory-desktop", "t", zero, "/repo", "GUI/desktop-tauri", "lock").state, CLEAN);
});

test("an audit body without a vulnerabilities map is unavailable, not zero findings", () => {
  // A report shape this script does not read must never fall through to the
  // empty-count branch; that is how a tool upgrade would silently print green.
  const shifted = runner([
    [/^pnpm --version/, { status: 0, stdout: "12.10.1", stderr: "" }],
    [/^pnpm audit/, { status: 0, stdout: JSON.stringify({ issues: { zod: {} }, metadata: { dependencies: {} } }), stderr: "" }],
  ]);
  const result = npmAuditSection("npm-advisory-desktop", "t", shifted, "/repo", "GUI/desktop-tauri", "lock");
  assert.equal(result.state, UNAVAILABLE, `a shape change gave ${result.state}`);
  assert.match(result.lines.join(" "), /metadata\.vulnerabilities/);
  assert.ok(!result.lines.join(" ").includes("nothing against this graph"), "an unreadable body must not read as an empty one");
});

test("the npm section names the client and version that produced the verdict", () => {
  // The doc used to claim only "pnpm", hiding that this host ran pnpm 12.10.1
  // while CI installs pnpm 10 — different audit shapes. Name the exact client.
  const clean = runner([
    [/^pnpm --version/, { status: 0, stdout: "12.10.1", stderr: "" }],
    [/^pnpm audit/, { status: 0, stdout: JSON.stringify({ advisories: {}, metadata: { vulnerabilities: { info: 0, low: 0, moderate: 0, high: 0, critical: 0 } } }), stderr: "" }],
  ]);
  const result = npmAuditSection("npm-advisory-desktop", "t", clean, "/repo", "GUI/desktop-tauri", "GUI/desktop-tauri/pnpm-lock.yaml");
  assert.equal(result.state, CLEAN);
  assert.match(result.lines[0], /Ran `pnpm 12\.10\.1 audit --json`/, "the verdict line must carry the client version");

  const issuesOnly = runner([
    [/^pnpm --version/, { status: 0, stdout: "10.0.0", stderr: "" }],
    [/^pnpm audit/, { status: 0, stdout: JSON.stringify({ issues: { zod: { severity: "high" } }, metadata: { dependencies: {} } }), stderr: "" }],
  ]);
  const refused = npmAuditSection("npm-advisory-desktop", "t", issuesOnly, "/repo", "GUI/desktop-tauri", "lock");
  assert.equal(refused.state, UNAVAILABLE, `the pnpm issues-only shape must not certify clean, saw ${refused.state}`);
  assert.match(refused.lines.join(" "), /pnpm 10\.0\.0 audit exited 0 without a metadata\.vulnerabilities map/);
});

test("the npm report shape counts severity levels once and says what it counted", () => {
  // npm 7+ prints `vulnerabilities` with a metadata.total that already sums the
  // levels; adding it back doubles the finding count and lists no advisory.
  const body = {
    auditReportVersion: 2,
    vulnerabilities: { zod: { severity: "high" }, glob: { severity: "moderate" } },
    metadata: { vulnerabilities: { info: 0, low: 0, moderate: 4, high: 2, critical: 0, total: 6 } },
  };
  const run = runner([
    [/^pnpm --version/, { status: null, stdout: "", stderr: "ENOENT" }],
    [/^npm --version/, { status: 0, stdout: "11.6.2", stderr: "" }],
    [/^npm audit/, { status: 1, stdout: JSON.stringify(body), stderr: "" }],
  ]);
  const result = npmAuditSection("npm-advisory-desktop", "t", run, "/repo", "GUI/desktop-tauri", "lock");
  assert.equal(result.state, FINDINGS);
  assert.equal(result.count, 6, "metadata.total must not be summed with the levels it already totals");
  assert.match(result.lines.join(" "), /sum of the severity counts/, "the basis of the count must be named");
  assert.doesNotMatch(result.lines.join(" "), /deduplicated by GHSA/, "no advisory record was listed, so no dedup may be claimed");
  assert.equal(auditVerdict(body).count, 6);
});

test("a non-zero cargo deny with a zero-error summary is not certified clean", () => {
  const run = runner(denyHandlers([[/^cargo deny -f json check all/, denyRun(denySummary(0), 1)]]));
  const result = cargoDenySection("cargo-deny-root", "t", run, "/repo", "deny.toml", "Cargo.lock", DB);
  assert.notEqual(result.state, CLEAN, "an exit this script did not expect cannot be a verdict of clean");
  assert.equal(result.state, FINDINGS);
  assert.match(result.lines.join(" "), /Exit 1/);
});

test("the run record takes HEAD and the dirty flag from git, never from a default", () => {
  const now = new Date("2026-12-18T12:00:00Z");
  const dirty = runner([
    [/^git rev-parse HEAD/, { status: 0, stdout: "abc123\n", stderr: "" }],
    [/^git status --porcelain/, { status: 0, stdout: " M Cargo.lock\n", stderr: "" }],
    [/^cargo deny --version/, denyVersion],
    [/^gh --version/, { status: 0, stdout: "gh version 2.104.0", stderr: "" }],
    [/^ls /, { status: 1, stdout: "", stderr: "not found" }],
  ]);
  const record = collectMeta({ GITHUB_REPOSITORY: "o/r" }, dirty, "/repo", now);
  assert.equal(record.sha, "abc123", "the header commit must be the one HEAD names");
  assert.equal(record.dirty, true, "an uncommitted change must be visible to the reader");
  assert.match(renderHeader(record), /dirty working tree/);
  assert.equal(record.freshness.label, "unknown", "an unreadable advisory database is never assumed fresh");

  const unreadable = runner([
    [/^git rev-parse HEAD/, { status: 0, stdout: "abc123\n", stderr: "" }],
    [/^git status --porcelain/, { status: null, stdout: "", stderr: "spawnSync git ENOENT" }],
    [/^cargo deny --version/, { status: null, stdout: "", stderr: "no" }],
    [/^gh --version/, { status: null, stdout: "", stderr: "no" }],
    [/^ls /, { status: 1, stdout: "", stderr: "not found" }],
  ]);
  assert.equal(collectMeta({ GITHUB_REPOSITORY: "o/r" }, unreadable, "/repo", now).dirty, true, "a failed status query reads as dirty, not clean");
});

test("audit advisories are counted once per GHSA even when a module repeats", () => {
  const parsed = {
    advisories: {
      1: { module_name: "minimatch", github_advisory_id: "GHSA-a", severity: "moderate", vulnerable_versions: ">=7" },
      2: { module_name: "minimatch", github_advisory_id: "GHSA-a", severity: "moderate", vulnerable_versions: ">=7" },
      3: { module_name: "glob", github_advisory_id: "GHSA-b", severity: "high", vulnerable_versions: ">=13" },
    },
    metadata: { vulnerabilities: { moderate: 2, high: 1 } },
  };
  const verdict = auditVerdict(parsed);
  assert.equal(verdict.count, 2, "two GHSAs, not three rows");
  assert.equal(verdict.advisories.length, 2);
});

test("registry origin reports the mirror as hygiene and stays clean for npmjs", () => {
  const mirror = [{ path: "workers/remote/package-lock.json" }];
  const mirrorText = `{
  "packages": {
    "node_modules/a": { "resolved": "https://registry.npmmirror.com/a/-/a-1.tgz", "integrity": "sha512-aaa" },
    "node_modules/b": { "resolved": "https://registry.npmmirror.com/b/-/b-1.tgz", "integrity": "sha512-bbb" }
  }
}`;
  const found = registryOriginSection("lockfile-registry-origin", "t", mirror, () => mirrorText);
  assert.equal(found.state, FINDINGS);
  assert.equal(found.count, 1);
  assert.match(found.lines.join(" "), /integrity on 2\/2 entries/, "the pinning ratio must be measured, not assumed");
  assert.match(found.lines.join(" "), /provenance hygiene, not a byte-pinning hole/);
  const official = registryOriginSection("lockfile-registry-origin", "t", [{ path: "x/package-lock.json" }], () => '"resolved": "https://registry.npmjs.org/a/-/a.tgz"');
  assert.equal(official.state, CLEAN);
  assert.deepEqual(foreignLockfiles([{ path: "notes.md" }], () => "https://registry.npmmirror.com/x"), [], "only lockfiles are examined");
  // The mirror carve-out is a byte-for-byte startsWith against an index path, so a
  // prefix at the wrong case re-counts these rows as first-party graphs and drops
  // the annotation that tells the reader they are imported.
  const withMirror = [...mirror, { path: "TUI/rikka/tools/termgrid/package-lock.json" }];
  const shaped = registryOriginSection("lockfile-registry-origin", "t", withMirror, () => mirrorText);
  assert.equal(shaped.count, 2, "both lockfiles resolve away from npmjs regardless of which tree they sit in");
  assert.match(shaped.lines[0], /; 1 of them are first-party trees\./, "the mirrored row must not be counted as first-party");
  assert.ok(
    shaped.lines.some((line) => line.startsWith("- `TUI/rikka/tools/termgrid/package-lock.json` (mirrored tree)")),
    "the row must name the tree it was imported from",
  );
});

test("dependabot coverage counts first-party gaps and excludes the mirrored tree", () => {
  const entries = [
    { path: ".github/dependabot.yml" },
    { path: "Cargo.lock" },
    { path: "GUI/desktop-tauri/pnpm-lock.yaml" },
    { path: "GUI/desktop-tauri/src-tauri/Cargo.lock" },
    { path: "TUI/rikka/Cargo.lock" },
    { path: "workers/remote/package-lock.json" },
  ];
  const config = `version: 2
updates:
  - package-ecosystem: "npm"
    directory: "/GUI/desktop-tauri"
  - package-ecosystem: "cargo"
    directory: "/GUI/desktop-tauri/src-tauri"
  - package-ecosystem: "github-actions"
    directory: "/"
`;
  const coverage = dependabotCoverage(entries, () => config);
  assert.equal(coverage.floated.length, 3);
  assert.deepEqual(coverage.owned, ["GUI/desktop-tauri/pnpm-lock.yaml", "GUI/desktop-tauri/src-tauri/Cargo.lock"]);
  assert.deepEqual(coverage.unowned, ["Cargo.lock", "workers/remote/package-lock.json"], "the kernel lockfile is the gap that matters");
  assert.deepEqual(coverage.mirrored, ["TUI/rikka/Cargo.lock"], "an imported tree is out of scope, not an unowned graph");
  assert.equal(parseDependabot(config).find((row) => row.ecosystem === "github-actions").directory, "/");
  const run = runner([[/^gh --version/, { status: 0, stdout: "gh 2.104", stderr: "" }], [/^gh api/, { status: 1, stdout: "", stderr: "gh: Not Found (HTTP 404)" }]]);
  const rendered = dependabotSection("dependabot-coverage", "t", run, entries, (rel) => (rel === ".github/dependabot.yml" ? config : ""), "o/r");
  assert.equal(rendered.state, FINDINGS);
  assert.equal(rendered.count, 2);
  assert.match(rendered.lines.join(" "), /unconfirmed/, "a 404 must be reported as unconfirmed, never as disabled or enabled");
  assert.match(rendered.lines.join(" "), /Not counted: 1 lockfile\(s\) under `TUI\/rikka\/`/, "the carve-out names the prefix a reader will grep for");
  // The floated directory is matched byte-for-byte against index directories, so a
  // config left at another case floats nothing and the gap reads as unowned.
  const stale = dependabotCoverage(entries, () => config.replace(/GUI/g, "Gui"));
  assert.deepEqual(stale.owned, [], "a directory at the wrong case is not coverage");
  assert.equal(stale.unowned.length, 4, "the two desktop lockfiles fall back to unowned, not silently vanish");
});

test("the retired govulncheck stub is named where a reader would trust it", () => {
  const workflow = `name: CI
on: pull_request
jobs:
  changes:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@1
      - run: node scripts/x.mjs
  govulncheck:
    if: always()
    runs-on: ubuntu-latest
    steps:
      - name: retired
        run: |
          echo "govulncheck: retired with the Go tree"
`;
  const entries = [{ path: ".github/workflows/ci.yml" }];
  const hits = alwaysGreenJobs(entries, () => workflow);
  assert.deepEqual(hits.map((hit) => hit.job), ["govulncheck"], `only the stub should be named, saw ${hits.map((hit) => hit.job)}`);
  assert.equal(hits[0].line, 9);
  const result = stubSection("retired-tool-stubs", "t", entries, () => workflow);
  assert.equal(result.state, FINDINGS);
  assert.match(result.lines.join(" "), /ci\.yml:9` job `govulncheck`/);
  assert.match(result.lines.join(" "), /standing false negative/);
  assert.equal(stubSection("x", "t", entries, () => "jobs:\n  real:\n    steps:\n      - uses: a/b@1\n").state, CLEAN);
});

test("the always-green detector only fires on a job that has a run step", () => {
  // A `needs`-only gate job carries no `run:` block, so `[].every(...)` is
  // vacuously true and it is reported as a retired stub. The `runs.length > 0`
  // guard is what stops that invented finding; deleting it turns this test red.
  const workflow = `name: CI
on: push
jobs:
  gate:
    needs: build
    runs-on: ubuntu-latest
  build:
    runs-on: ubuntu-latest
    steps:
      - run: cargo build
  stub:
    runs-on: ubuntu-latest
    steps:
      - name: retired
        run: echo retired
`;
  const hits = alwaysGreenJobs([{ path: ".github/workflows/ci.yml" }], () => workflow);
  assert.deepEqual(hits.map((hit) => hit.job), ["stub"], `a job with no run step is not a stub, saw ${hits.map((hit) => hit.job)}`);
});

test("the drift comparison ignores the run record but never a section state", () => {
  // A committed report ages by its front-matter date alone, so a comparison
  // that kept it would be red on every run after the day it was written.
  const base = renderReport(fullSections(), meta({ reviewed: "2026-12-17" }));
  const later = renderReport(fullSections(), meta({ sha: "00112233445566778899aabbccddeeff00112233", dirty: true, generated: "2026-12-18T00:00:00Z", reviewed: "2026-12-18" }));
  assert.notEqual(base, later, "the two runs must differ outside the stripped block");
  assert.equal(stripRunRecord(base), stripRunRecord(later), "a newer run record is not a change in verdict");
  const moved = renderReport(
    fullSections().map((item, index) => (index === 0 ? { ...item, state: FINDINGS, count: 3 } : item)),
    meta({ reviewed: "2026-12-17" }),
  );
  assert.notEqual(stripRunRecord(base), stripRunRecord(moved), "a section changing state must stay visible to the drift check");
});

test("an argument cmd.exe cannot be quoted around is refused before a shell sees it", () => {
  // cmd ignores backslash-escaped quotes, so `\"` inside a quoted argument ends
  // the quoting and the rest of the value becomes a new command on the line.
  const hostile = attemptShell("echo", ['x"&echo PWNED&y'], {});
  assert.equal(hostile.status, null, "the value must never reach a shell at all");
  assert.match(hostile.stderr, /refused/);
  assert.ok(!String(hostile.stdout).includes("PWNED"), "a split command line executed the payload");
  const paged = attemptShell("echo", ["repos/o/r/code-scanning/alerts?state=open&per_page=100&page=1"], {});
  assert.equal(paged.status, 0, "a quotable metacharacter must still run, or every paged API call breaks");
  assert.match(paged.stdout, /per_page=100&page=1/);
});

test("the quoter answers null where cmd.exe has no quoting form, never an escape", () => {
  // The refusal is quote's own result, not a check the caller may forget: an
  // escaped `\"` here would be dead code today and a live hole for the next caller.
  for (const value of ['x"&echo PWNED&y', "a\nb", "a\rb", '"', "line1\nline2&echo PWNED"]) {
    assert.equal(quote(value), null, `cmd.exe cannot quote around ${JSON.stringify(value)}, so it must refuse it`);
  }
  assert.equal(quote("cargo"), "cargo", "a value with no metacharacter must reach cmd unchanged");
  const wrapped = quote("alerts?state=open&per_page=100&page=1");
  assert.equal(wrapped, '"alerts?state=open&per_page=100&page=1"', "the `&` must be wrapped, or the line splits in two");
  assert.ok(!wrapped.includes("\\"), `a backslash escape cmd.exe does not read leaked into ${wrapped}`);
});

test("a newline argument never reaches the shell, quoted or not", () => {
  // Inside cmd's double quotes a newline still terminates the command, so this
  // is the second half of the refusal: the spawn must not happen at all.
  for (const value of ["a\nb", "a\rb"]) {
    const out = attemptShell("echo", [value], {});
    assert.equal(out.status, null, `${JSON.stringify(value)} was handed to cmd.exe instead of refused`);
    assert.match(out.stderr, /refused/);
    assert.equal(out.stdout, "", "a refused argument must produce no output");
  }
});

test("the rendered document keeps every state distinct", () => {
  const sections = [
    titled("cargo-deny-root", CLEAN, { lines: ["Ran at the root."] }),
    titled("cargo-deny-desktop", UNAVAILABLE, { lines: ["Reason: cargo-deny is not installed"] }),
    titled("npm-advisory-desktop", FINDINGS, { lines: ["- `zod` — GHSA-x (high)"], count: 8 }),
    titled("lockfile-registry-origin", FINDINGS, { lines: ["- `x` — mirror"], count: 4 }),
    titled("codeql-open-alerts", FINDINGS, { lines: ["Open alerts: 136."], count: 136 }),
    titled("dependabot-coverage", NOT_APPLICABLE, { lines: ["Reason: no dependabot config"] }),
    titled("retired-tool-stubs", FINDINGS, { lines: ["- `ci.yml:271`"], count: 3 }),
  ];
  const document = renderReport(sections, meta());
  for (const needle of ["`checked-clean`", "`findings(8)`", "`unavailable`", "`not-applicable`", "never folded into `checked-clean`"]) {
    assert.ok(document.includes(needle), `rendered report lost the state marker ${needle}`);
  }
  assert.match(document, /owner: @SivanCola/, "the front-matter must satisfy the docs lint rules");
  assert.match(document, /reviewed: 2026-12-18/);
  assert.match(document, /findings\(136\)/);
});

test("redact strips every credential shape a tool could echo into its tail", () => {
  // These are the minimum the review demanded: docs/ is not scanned by
  // scripts/credential-leak-check.mjs, so the rendered tail is the only guard.
  assert.ok(!redact("token=ghp_SECRETaaaaaaaaaaaaaaaaaaaaaaaaaaaa").includes("ghp_SECRET"));
  assert.ok(!redact("github_pat_11ABCDEFG0helloworld_SecretSecretSecret").includes("github_pat_11"));
  assert.ok(!redact("push https://x-access-token@github.com/o/r").includes("x-access-token@"));
  assert.ok(!redact("use https://user:hunter2@registry.npmjs.org/a").includes("hunter2"));
  assert.ok(!redact("Authorization: Bearer gho_SECRETbbbbbbbbbbbbbbbbbbbb").includes("Bearer gho_SECRET"));
});

test("a fake token in an audit stderr tail never reaches the rendered document", () => {
  const leaked = "npm ERR! could not authenticate\nnpm ERR! Authorization: Bearer ghp_FAKE1234567890ABCDEF\nnpm ERR! retry https://ci-bot:notasecret@registry.npmjs.org";
  const run = runner([
    [/^pnpm --version/, { status: 0, stdout: "10.0.0", stderr: "" }],
    [/^pnpm audit/, { status: 1, stdout: "not json", stderr: leaked }],
  ]);
  const npm = npmAuditSection("npm-advisory-desktop", SECTIONS[2].title, run, "/repo", "GUI/desktop-tauri", "GUI/desktop-tauri/pnpm-lock.yaml");
  assert.equal(npm.state, UNAVAILABLE, `a shapeless audit must be unavailable, saw ${npm.state}`);
  const document = renderReport(fullSections().map((item) => (item.id === "npm-advisory-desktop" ? npm : item)), meta());
  for (const needle of ["ghp_FAKE1234567890ABCDEF", "notasecret", "Bearer", "x-access-token"]) {
    assert.ok(!document.includes(needle), `the rendered document leaked a credential marker: ${needle}`);
  }
  assert.ok(document.includes("[redacted]"), "the tail must show the redaction marker, not the raw line");
});
