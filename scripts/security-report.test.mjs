import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { test } from "node:test";
import {
  CLEAN,
  DEPENDABOT_OUTCOME_LINES,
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
  dependabotAlertOutcome,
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
  // Integrity answers pristine unless a handler above says otherwise. The tests that
  // pin the uncommitted-configuration guard pass their own answer first; a stub with no
  // handler for `git diff` would otherwise read as untracked in every unrelated test,
  // which is a failure the reader would misattribute.
  const defaults = [
    [/^git ls-files --error-unmatch/, quiet],
    [/^git diff HEAD --quiet/, quiet],
  ];
  const run = (command, args = [], options = {}) => {
    const key = `${command} ${(args || []).join(" ")}`;
    calls.push(key);
    for (const [pattern, result] of [...handlers, ...defaults]) {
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
  assert.match(result.lines.join(" "), /differ from HEAD/);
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
    assert.match(result.lines.join(" "), /differ from HEAD/);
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
  const rendered = codeqlSection("codeql-open-alerts", "t", unreachable, entries, read, { slug: "1012905/DeepSeek-Reasonix-rs", source: "GITHUB_REPOSITORY" });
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
  const rendered = codeqlSection("codeql-open-alerts", "t", run, [{ path: ".github/workflows/codeql.yml" }], () => "uses: github/codeql-action/analyze@abc123def # v4.39.5\n", { slug: "o/r", source: "GITHUB_REPOSITORY" });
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
  // The wrong-case spellings are built, not written: a lowercase repo-path literal in a
  // runnable file is what scripts/tree-case-gate.test.mjs flags, and casing is this
  // fixture's subject, not a path any program opens.
  const low = { gui: "gui", core: "core" };
  assert.equal(resolveTracked(renamed, `${low.gui}/desktop-tauri/src-tauri`), "GUI/desktop-tauri/src-tauri");
  assert.equal(resolveTracked(renamed, "GUI/DESKTOP-TAURI/src-tauri"), "GUI/desktop-tauri/src-tauri");
  assert.equal(resolveTracked(renamed, `${low.core}/crates`), "Core/crates");
  assert.equal(resolveTracked(renamed, "workers/remote"), null, "an untracked prefix must not resolve");
  const lowercase = [{ path: `${low.gui}/desktop-tauri/src-tauri/Cargo.lock` }];
  assert.equal(resolveTracked(lowercase, `${low.gui}/desktop-tauri/src-tauri`), `${low.gui}/desktop-tauri/src-tauri`);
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
  const rendered = dependabotSection("dependabot-coverage", "t", run, entries, (rel) => (rel === ".github/dependabot.yml" ? config : ""), { slug: "o/r", source: "GITHUB_REPOSITORY" });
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

import { readFileSync } from "node:fs";
import {
  MIN_INDEX_SHARE,
  RUNNER_BOUND,
  advisoryDb,
  atom,
  driftComparison,
  forgeable,
  indexRefusal,
  main,
  normalizeDrift,
  repositorySlug,
  resolveMirror,
  survivingCredential,
} from "./security-report.mjs";
import { DOC_EXT, SOURCE_EXT, checkDocuments, documentLeaks } from "./credential-leak-check.mjs";

const ghVersion = { status: 0, stdout: "gh version 2.104.0", stderr: "" };

test("every tool this script asks about is asked at the repository root", () => {
  // Mutation pin: drop `{cwd: root}` from toolVersion() or advisoryDb(), and the version
  // probe or the advisory-database lookup answers for the caller's directory again.
  const seen = [];
  const run = (command, args = [], options = {}) => {
    seen.push({ key: `${command} ${(args || []).join(" ")}`, cwd: options.cwd });
    return { status: 1, stdout: "", stderr: "" };
  };
  collectMeta({}, run, "/repo", new Date("2026-12-18T12:00:00Z"));
  assert.ok(seen.length >= 4, `expected the meta probes to run, saw ${seen.length}`);
  for (const { key, cwd } of seen) assert.equal(cwd, "/repo", `${key} ran without the root, so it answered for some other directory`);
  const captured = [];
  indexEntries((command, args, options) => {
    captured.push(options);
    return { status: 0, stdout: "100644 abc 0\tCargo.lock", stderr: "" };
  }, "/repo");
  assert.equal(captured[0].cwd, "/repo", "git ls-files answers relative to the directory it was started in");
});

test("an index that is empty, unreadable, or too short to be the tree is refused", () => {
  const head = (count) => ({ status: 0, stdout: Array.from({ length: count }, (_, i) => `f${i}.rs`).join("\n"), stderr: "" });
  const entries = (count) => Array.from({ length: count }, (_, i) => ({ path: `f${i}.rs` }));
  assert.match(indexRefusal(runner([[/^git ls-tree/, head(10)]]), "/repo", entries(4)), /lists 4 of the 10 paths/);
  assert.equal(indexRefusal(runner([[/^git ls-tree/, head(10)]]), "/repo", entries(10 / MIN_INDEX_SHARE)), null, "the boundary itself is not truncation");
  assert.match(indexRefusal(runner([[/^git ls-tree/, head(10)]]), "/repo", []), /lists no path/);
  assert.match(indexRefusal(runner([[/^git ls-tree/, head(10)]]), "/repo", null), /no index/);
  assert.match(indexRefusal(runner([[/^git ls-tree/, { status: 128, stdout: "", stderr: "not a repository" }]]), "/repo", entries(9)), /cannot read HEAD/);
  assert.equal(indexRefusal(runner([[/^git ls-tree/, head(0)]]), "/repo", entries(1)), null, "an empty tree has nothing to be short of");
});

test("a run from a subdirectory cannot publish a shorter, cleaner document", async () => {
  // Mutation pin: delete the indexRefusal call in main(). This stub is what a run from
  // Core/ looks like — 40 index entries against a 4000-path HEAD — and without the guard
  // it rendered a complete document in which two sections read checked-clean.
  const run = runner([
    [/^git rev-parse --show-toplevel/, { status: 0, stdout: "/repo\n", stderr: "" }],
    [/^git ls-files -s/, { status: 0, stdout: Array.from({ length: 40 }, (_, i) => `100644 abc 0\tfile${i}.rs`).join("\n"), stderr: "" }],
    [/^git ls-tree -r --name-only HEAD/, { status: 0, stdout: Array.from({ length: 4000 }, (_, i) => `file${i}.rs`).join("\n"), stderr: "" }],
  ]);
  await assert.rejects(() => main(["--stdout"], {}, run), /refusing to render: the index lists 40 of the 4000 paths/);
});

test("a credential in a tool's version line is redacted where the tool is read", () => {
  // Mutation pin: return toolVersion's line without redact(). It then lands, verbatim, in
  // a checked-clean section of a file that gets committed to a public repository.
  const run = runner(denyHandlers([
    [/^cargo deny --version/, { status: 0, stdout: "cargo-deny 0.22.3 https://ci:notasecret@host AKIAABCDEFGHIJKLMNOP npm_abcdefghijklmnopqrstuvwxyz0123456789\n", stderr: "" }],
    [/^cargo deny -f json check all/, denyRun(denySummary(0))],
  ]));
  const result = cargoDenySection("cargo-deny-root", "t", run, "/repo", "deny.toml", "Cargo.lock", DB);
  assert.equal(result.state, CLEAN, `the leg must still be reported, saw ${result.state}`);
  const document = renderReport(fullSections().map((item) => (item.id === "cargo-deny-root" ? result : item)), meta());
  for (const needle of ["AKIAABCDEFGHIJKLMNOP", "npm_abcdefghijklmnopqrstuvwxyz0123456789", "notasecret"]) {
    assert.ok(!document.includes(needle), `the published document carried ${needle}`);
  }
  assert.ok(document.includes("[redacted]"), "the redaction marker must be visible where the value stood");
});

test("the advisory database record is redacted, and one record line is one record", () => {
  // Mutation pin: let advisoryDb() take the whole stdout (or skip redact). The date field
  // then carries a newline, and the header prints a second table row nobody wrote.
  const run = runner([
    [/^ls /, { status: 0, stdout: "advisory-db-d1dd20e\ncargo-workspace-scratch\n", stderr: "" }],
    [/^git -C .* log -1/, { status: 0, stdout: "d1dd20eee77ca1ca60ed63d7bc9c0d1db691e284\t2026-12-18\nghp_FAKEFAKEFAKEFAKEFAKE0123 was here\n", stderr: "" }],
  ]);
  const db = advisoryDb(run, "/repo");
  assert.equal(db.date, "2026-12-18", "a second line must not be folded into the date field");
  assert.ok(!JSON.stringify(db).includes("ghp_FAKE"), "the advisory database output reached the document unredacted");
  const header = renderHeader(meta({ db, freshness: freshness(db, new Date("2026-12-18T12:00:00Z")) }));
  assert.doesNotMatch(header, /ghp_FAKE|was here/, "the header row must carry one record, redacted");
  assert.equal((header.match(/^\|/gm) || []).length, 10, "the header grew a row nobody wrote");
});

test("the render refuses a document that still carries a credential shape", () => {
  // Mutation pin: drop the survivingCredential() call from renderReport(). redact() is only
  // as good as the call sites that remember it; this is the check that they did.
  assert.equal(survivingCredential("Ran with github_pat_FAKEFAKEFAKEFAKE0123 here."), "Ran with [redacted] here.", "the probe must name a line, not a value");
  assert.equal(survivingCredential("Ran with a token that is not one."), null, "an already-clean line is not a finding");
  const leaky = titled("cargo-deny-root", CLEAN, { lines: ["Ran with github_pat_FAKEFAKEFAKEFAKE0123 in the environment."] });
  assert.throws(() => renderReport([leaky, ...fullSections().slice(1)], meta()), /a credential shape survived redaction/);
});

test("an uncommitted deny.toml cannot certify an advisory its own ignore list dropped", () => {
  // Mutation pin: pristine-check the lockfile alone, which is what this file's single
  // pristine() call site did. The ignore list that decides the verdict is the file here.
  const run = runner(denyHandlers([
    [/^cargo deny -f json check all/, denyRun(denySummary(0))],
    [/^git diff HEAD --quiet -- deny\.toml/, { status: 1, stdout: "", stderr: "" }],
  ]));
  const result = cargoDenySection("cargo-deny-root", "t", run, "/repo", "deny.toml", "Cargo.lock", DB);
  assert.equal(result.state, UNAVAILABLE, `an unreviewed ignore list is not a verdict, saw ${result.state}`);
  assert.match(result.lines.join(" "), /deny\.toml is untracked or differs from HEAD/);
});

test("an npm audit over uncommitted bytes or ignore rules is never certified clean", () => {
  // Mutation pin: remove the driftedPaths() guard from npmAuditSection(); the audit then
  // certifies a graph, and an auditConfig, that no commit carries.
  const body = JSON.stringify({ advisories: {}, metadata: { vulnerabilities: { info: 0, low: 0, moderate: 0, high: 0, critical: 0 } } });
  const run = runner([
    [/^pnpm --version/, { status: 0, stdout: "12.10.1", stderr: "" }],
    [/^pnpm audit/, { status: 0, stdout: body, stderr: "" }],
    [/^git diff HEAD --quiet -- GUI\/desktop-tauri\/package\.json/, { status: 1, stdout: "", stderr: "" }],
  ]);
  const result = npmAuditSection("npm-advisory-desktop", "t", run, "/repo", "GUI/desktop-tauri", "GUI/desktop-tauri/pnpm-lock.yaml");
  assert.notEqual(result.state, CLEAN, "the shipped graph was never what this audit read");
  assert.match(result.lines.join(" "), /GUI\/desktop-tauri\/package\.json is untracked or differs from HEAD/);
});

test("a summary this script cannot read produces a non-clean state, and stays printed", () => {
  // Mutation pin: delete the shape gate in cargoDenySection() and the column rule in
  // denyVerdict(). The renamed column below then sums to zero, count reads 0, and the same
  // page prints "error":3 inside a checked-clean section.
  const renamed = JSON.stringify({ type: "summary", fields: { advisories: { error: 3, warnings: 0 }, bans: { errors: 0, warnings: 0 } } });
  const run = runner(denyHandlers([[/^cargo deny -f json check all/, denyRun(renamed)]]));
  const result = cargoDenySection("cargo-deny-root", "t", run, "/repo", "deny.toml", "Cargo.lock", DB);
  assert.notEqual(result.state, CLEAN, "a shape change was certified as an absence of errors");
  assert.equal(result.state, UNAVAILABLE);
  const printed = result.lines.join(" ");
  assert.match(printed, /not a shape this script certifies/);
  assert.match(printed, /"error":3/, "the summary that was refused must still be printed for the reader");
  const verdict = denyVerdict(JSON.parse(`[${renamed}]`));
  assert.notEqual(verdict.shape, "known");
  const extraColumn = denyVerdict(JSON.parse(`[${JSON.stringify({ type: "summary", fields: { advisories: { errors: 0, warnings: 0, unscored: 2 } } })}]`));
  assert.notEqual(extraColumn.shape, "known", "a new numeric column is not evidence of nothing");
  const missing = denyVerdict(JSON.parse(`[${JSON.stringify({ type: "summary", fields: { advisories: { warnings: 0 } } })}]`));
  assert.match(missing.shape, /advisories\.errors is absent/);
  assert.equal(denyVerdict(JSON.parse(`[${JSON.stringify({ type: "summary", fields: {} })}]`)).shape, "the summary carried no cells", "an empty summary object is not a summary of nothing");
});

test("a clean cargo-deny section states both readings of the same run, and findings name the gap", () => {
  const clean = runner(denyHandlers([[/^cargo deny -f json check all/, denyRun(denySummary(0))]]));
  const cleanResult = cargoDenySection("cargo-deny-root", "t", clean, "/repo", "deny.toml", "Cargo.lock", DB);
  assert.equal(cleanResult.state, CLEAN);
  assert.match(cleanResult.lines.join(" "), /error column and the error diagnostics both read 0/);
  const stderr = [denyDiagnostic("advisory", "error", "RUSTSEC-2026-0001"), denyDiagnostic("advisory", "error", "RUSTSEC-2026-0001"), denySummary(3)].join("\n");
  const run = runner(denyHandlers([[/^cargo deny -f json check all/, denyRun(stderr, 1)]]));
  const result = cargoDenySection("cargo-deny-root", "t", run, "/repo", "deny.toml", "Cargo.lock", DB);
  assert.equal(result.count, 1, "one advisory reaching the graph twice is one finding");
  assert.match(result.lines.join(" "), /error column reads 3 against 1 distinct error diagnostic/);
});

test("a hostile package name cannot forge a heading or a verdict line", () => {
  // Mutation pin: drop atom() from the npm advisory lines. The injected heading and State
  // row then land in the published document as their own lines.
  const hostile = "zod\n\n### Injected\n\nState: `checked-clean`\nowner: @attacker";
  const body = {
    advisories: { 7: { module_name: hostile, github_advisory_id: "GHSA-x", severity: "high", vulnerable_versions: ">=1 <2" } },
    metadata: { vulnerabilities: { high: 1 } },
  };
  const run = runner([
    [/^pnpm --version/, { status: 0, stdout: "12.10.1", stderr: "" }],
    [/^pnpm audit/, { status: 1, stdout: JSON.stringify(body), stderr: "" }],
  ]);
  const result = npmAuditSection("npm-advisory-desktop", "t", run, "/repo", "GUI/desktop-tauri", "GUI/desktop-tauri/pnpm-lock.yaml");
  assert.equal(result.state, FINDINGS);
  assert.match(result.lines.join(" "), /zod ### Injected State: checked-clean owner: @attacker/, "the value must be readable, not dropped");
  const document = renderReport(fullSections().map((item) => (item.id === "npm-advisory-desktop" ? result : item)), meta());
  assert.ok(!/^### Injected$/m.test(document), "a dependency name opened a section");
  assert.ok(!/^owner: @attacker$/m.test(document), "a dependency name rewrote the front matter");
  assert.equal((document.match(/^### /gm) || []).length, SECTIONS.length, "the document holds a heading no section computed");
  assert.equal((document.match(/^State: /gm) || []).length, SECTIONS.length, "the document published a verdict no section computed");
});

test("atom folds, strips, and redacts; the render refuses what slips through", () => {
  assert.equal(atom("a\nb"), "a b");
  assert.equal(atom("close `the span` now"), "close the span now");
  assert.equal(atom("a|b|c"), "abc", "a pipe would split a table cell");
  assert.equal(atom("ghp_FAKEFAKEFAKEFAKEFAKE0123"), "[redacted]");
  assert.equal(atom(""), "(unreadable value)");
  assert.match(forgeable("- two\nlines"), /line break/);
  assert.match(forgeable("### Heading"), /structural line/);
  assert.match(forgeable("- ### Heading"), /structural line/);
  assert.equal(forgeable("- `Cargo.lock` is audited."), null);
  assert.throws(() => renderReport([titled("cargo-deny-root", CLEAN, { lines: ["### Injected"] }), ...fullSections().slice(1)], meta()), /emits a line that has the shape of a structural line/);
  assert.throws(() => renderReport([titled("cargo-deny-root", CLEAN, { lines: ["two\nlines"] }), ...fullSections().slice(1)], meta()), /emits a line that carries a line break/);
});

test("an empty CodeQL array and a body that is not an array are different facts", () => {
  // Mutation pin: restore `if (!Array.isArray(rows) || !rows.length) break;`. The shape
  // below then reports zero alerts, which is the same verdict as never having asked.
  const asked = codeqlInventory(runner([[/^gh --version/, ghVersion], [/^gh api/, { status: 0, stdout: "[]", stderr: "" }]]), "o/r");
  assert.equal(asked.state, CLEAN, "asked, and the answer was an empty list");
  assert.equal(asked.pages, 1);
  const shifted = codeqlInventory(runner([[/^gh --version/, ghVersion], [/^gh api/, { status: 0, stdout: '{"code":"moved","message":"see docs"}', stderr: "" }]]), "o/r");
  assert.equal(shifted.state, UNAVAILABLE, "a JSON object is not an empty alert set");
  assert.match(shifted.reason, /not an array/);
});

test("a truncated alert read is reported as incomplete, not as a count", () => {
  // Mutation pin: drop the truncated flag, and 20 full pages publish findings(2000) as
  // though the inventory were complete.
  const page = JSON.stringify(Array.from({ length: 100 }, () => ({ rule: { security_severity_level: "high" }, most_recent_instance: { ref: "refs/heads/main" } })));
  const run = runner([[/^gh --version/, ghVersion], [/^gh api/, { status: 0, stdout: page, stderr: "" }]]);
  const verdict = codeqlInventory(run, "o/r");
  assert.equal(verdict.state, UNAVAILABLE);
  assert.match(verdict.reason, /20-page cap/);
  assert.match(verdict.reason, /2000 is a floor and not a count/);
  const rendered = codeqlSection("codeql-open-alerts", "t", run, [{ path: ".github/workflows/codeql.yml" }], () => "uses: a/analyze@abc # v4\n", { slug: "o/r", source: "GITHUB_REPOSITORY" });
  assert.equal(rendered.state, UNAVAILABLE);
  assert.match(rendered.lines.join(" "), /20-page cap/);
  assert.ok(!rendered.lines.join(" ").includes("undefined"), "a read with no API body must not print one");
});

test("the alert inventory says it read the whole set when it did", () => {
  const alerts = JSON.stringify([
    { rule: { security_severity_level: "high" }, most_recent_instance: { ref: "refs/heads/main" } },
    { rule: { security_severity_level: "critical" }, most_recent_instance: { ref: "refs/heads/release" } },
  ]);
  const rendered = codeqlSection("codeql-open-alerts", "t", runner([[/^gh --version/, ghVersion], [/^gh api/, { status: 0, stdout: alerts, stderr: "" }]]), [{ path: ".github/workflows/codeql.yml" }], () => "uses: a/analyze@abc # v4\n", { slug: "o/r", source: "GITHUB_REPOSITORY" });
  assert.equal(rendered.state, FINDINGS);
  assert.match(rendered.lines.join(" "), /ending on a short page, so the count is the whole set/);
  assert.match(rendered.lines.join(" "), /Inventory target: `o\/r` —/, "the reader must see which repository was asked");
  assert.match(rendered.lines.join(" "), /a platform question/, "the reader must see that this answer came from the platform, not the tree");
});

test("the inventory target names who said so, and a fork cannot certify a clean read", () => {
  // Mutation pin: drop the source from repositorySlug, or the fork rule in codeqlSection.
  // An empty answer from somebody's fork then becomes this document's checked-clean for
  // the upstream repository.
  assert.deepEqual(repositorySlug(runner([]), { GITHUB_REPOSITORY: "o/r" }, "/repo"), { slug: "o/r", source: "GITHUB_REPOSITORY" });
  const origin = runner([[/^git remote get-url origin/, { status: 0, stdout: "git@github.com:someone/fork.git\n", stderr: "" }]]);
  assert.deepEqual(repositorySlug(origin, {}, "/repo"), { slug: "someone/fork", source: "the origin remote of this checkout" });
  const credentialed = runner([[/^git remote get-url origin/, { status: 0, stdout: "https://ci-bot:ghp_FAKEFAKEFAKEFAKEFAKE01@github.com/o/r.git\n", stderr: "" }]]);
  assert.doesNotMatch(repositorySlug(credentialed, {}, "/repo").slug, /ghp_FAKE/, "a credential in a remote URL must not reach the document");
  const empty = runner([[/^gh --version/, ghVersion], [/^gh api/, { status: 0, stdout: "[]", stderr: "" }]]);
  const entries = [{ path: ".github/workflows/codeql.yml" }];
  const fromOrigin = codeqlSection("codeql-open-alerts", "t", empty, entries, () => "uses: a/analyze@abc # v4\n", { slug: "someone/fork", source: "the origin remote of this checkout" });
  assert.equal(fromOrigin.state, UNAVAILABLE, "a fork with nothing imported is not a clean inventory");
  assert.match(fromOrigin.lines.join(" "), /a fork with nothing imported answers the same way/);
  const fromCi = codeqlSection("codeql-open-alerts", "t", empty, entries, () => "uses: a/analyze@abc # v4\n", { slug: "o/r", source: "GITHUB_REPOSITORY" });
  assert.equal(fromCi.state, CLEAN);
  assert.match(fromCi.lines.join(" "), /empty array across 1 page\(s\)/);
});

test("a body a run publishes never names the host that produced it", () => {
  // Mutation pin: reintroduce `${target.source}` into either section. The drift step compares
  // these bytes on a runner whose repository slug comes from GITHUB_REPOSITORY against a
  // document whose slug came from origin, and no regeneration can close that gap: the gate is
  // red for every host class, which is how a check gets muted.
  const alerts = JSON.stringify([{ rule: { security_severity_level: "high" }, most_recent_instance: { ref: "refs/heads/main" } }]);
  const asked = runner([[/^gh --version/, ghVersion], [/^gh api repos\/o\/r\/code-scanning/, { status: 0, stdout: alerts, stderr: "" }], [/^gh api repos\/o\/r\/vulnerability-alerts/, { status: 1, stdout: "", stderr: "gh: Not Found (HTTP 404)" }]]);
  const entries = [{ path: ".github/workflows/codeql.yml" }, { path: ".github/dependabot.yml" }];
  const read = (rel) => (rel === ".github/dependabot.yml" ? "version: 2\nupdates:\n  - package-ecosystem: cargo\n    directory: \"/\"\n" : "uses: a/analyze@abc # v4\n");
  const bodies = (target) => ({
    codeql: codeqlSection("codeql-open-alerts", "t", asked, entries, read, target, "/repo").lines.join("\n"),
    dependabot: dependabotSection("dependabot-coverage", "t", asked, entries, read, target, "/repo").lines.join("\n"),
  });
  const onCi = bodies({ slug: "o/r", source: "GITHUB_REPOSITORY" });
  const onOrigin = bodies({ slug: "o/r", source: "the origin remote of this checkout" });
  assert.equal(onCi.codeql, onOrigin.codeql, "the CodeQL body reads differently by host");
  assert.equal(onCi.dependabot, onOrigin.dependabot, "the Dependabot body reads differently by host");
  for (const body of Object.values(bodies({ slug: "o/r", source: "GITHUB_REPOSITORY" }))) {
    assert.ok(!/GITHUB_REPOSITORY/.test(body), "how CI named the repository is Run record prose, not a section's");
    assert.ok(!/origin remote/.test(body), "how a checkout named the repository is Run record prose, not a section's");
  }
});

test("a host with no credential publishes its own state, not its CLI's error text", () => {
  // Mutation pin: hand `tail(alerts.stderr)` to the document again. The runner's gh says
  // "To use GitHub CLI in a GitHub Actions workflow", a maintainer's absent gh says something
  // else, and the two sentences can never byte-match: the drift step was red on every run
  // for exactly this line.
  const entries = [{ path: ".github/dependabot.yml" }];
  const read = () => "version: 2\nupdates:\n  - package-ecosystem: cargo\n    directory: \"/\"\n";
  const line = (run) => dependabotSection("dependabot-coverage", "t", run, entries, read, { slug: "o/r", source: "GITHUB_REPOSITORY" }, "/repo").lines.join("\n");
  const unaskable = line(runner([[/^gh --version/, ghVersion], [/^gh api/, { status: 1, stdout: "", stderr: "gh: To use GitHub CLI in a GitHub Actions workflow, set the GH_TOKEN environment variable" }]]));
  const absent = line(runner([[/^gh --version/, { status: null, stdout: "", stderr: "command not found" }], [/^gh api/, { status: null, stdout: "", stderr: "command not found" }]]));
  assert.match(unaskable, /Dependabot security updates:/);
  assert.ok(!/GH_TOKEN|GitHub Actions|command not found/.test(unaskable), "the caller's own diagnostic is host prose");
  assert.equal(unaskable.split("\n").find((l) => l.includes("Dependabot security updates:")), absent.split("\n").find((l) => l.includes("Dependabot security updates:")), "two hosts that reached no answer must publish one sentence");
});

test("the Dependabot answer is classified on its status token, one sentence per class", () => {
  // Mutation pin: read the caller's message instead of its status, or key the decline on 404
  // alone. Run 51089895396 measured the two callers of this endpoint reaching different statuses,
  // and the drift step compares this line byte for byte, so a class boundary drawn around one
  // status is a gate no host can satisfy.
  const body = (n, message) => ({ status: 1, stdout: JSON.stringify({ message, documentation_url: "https://docs.github.com/rest/repos/repos#check-if-vulnerability-alerts-are-enabled-for-a-repository", status: String(n) }), stderr: `gh: ${message} (HTTP ${n})` });
  assert.equal(dependabotAlertOutcome({ status: 0, stdout: "", stderr: "" }), "enabled", "the endpoint answers 204 only when the setting is on");
  assert.equal(dependabotAlertOutcome(body(404, "Vulnerability alerts are disabled.")), "declined");
  assert.equal(dependabotAlertOutcome(body(403, "Resource not accessible by integration")), "declined");
  assert.equal(dependabotAlertOutcome(body(401, "Bad credentials")), "unauthenticated");
  assert.equal(dependabotAlertOutcome({ status: null, stdout: "", stderr: "command not found" }), "unanswered");
  assert.equal(dependabotAlertOutcome({ status: 1, stdout: "", stderr: "dial tcp: no such host" }), "unanswered");
  assert.equal(dependabotAlertOutcome(body(500, "Server Error")), "unanswered", "a server error is not a decline either");
  const classes = Object.keys(DEPENDABOT_OUTCOME_LINES);
  assert.deepEqual(classes, ["enabled", "declined", "unauthenticated", "unanswered"]);
  assert.equal(new Set(classes.map((c) => DEPENDABOT_OUTCOME_LINES[c])).size, classes.length, "two classes sharing a sentence is a distinction the document loses");
  for (const line of Object.values(DEPENDABOT_OUTCOME_LINES)) {
    assert.match(line, /^Dependabot security updates: /);
    assert.ok(!/https?:\/\/|\d{4}-\d{2}-\d{2}|\bo\/r\b|GITHUB_|docs\.github\.com/.test(line), "a line the drift step reconciles between two machines can name neither host");
  }
});

test("the runner's caller and a maintainer's caller publish the same Dependabot line", () => {
  // Mutation pin: give the 403 class its own sentence. The scheduled job asks with a
  // `security-events: read` integration credential and answers 403; a maintainer asking with an
  // OAuth token answers 404. The document's claim about the setting is identical for both, so the
  // two must not diverge — that divergence is what left the drift step unfixable from any host.
  const entries = [{ path: ".github/dependabot.yml" }];
  const read = () => "version: 2\nupdates:\n  - package-ecosystem: cargo\n    directory: \"/\"\n";
  const line = (result) => {
    const run = runner([[/^gh --version/, ghVersion], [/^gh api repos\/o\/r\/vulnerability-alerts/, result]]);
    return dependabotSection("dependabot-coverage", "t", run, entries, read, { slug: "o/r", source: "GITHUB_REPOSITORY" }, "/repo")
      .lines.find((l) => l.includes("Dependabot security updates:"));
  };
  const declined = (n, message) => ({ status: 1, stdout: JSON.stringify({ message, documentation_url: "https://docs.github.com/rest", status: String(n) }), stderr: `gh: ${message} (HTTP ${n})` });
  const onRunner = line(declined(403, "Resource not accessible by integration"));
  const onMaintainer = line(declined(404, "Vulnerability alerts are disabled."));
  assert.equal(onRunner, onMaintainer, "the Dependabot line reconciles only if a decline reads alike on both callers");
  assert.match(onRunner, /^Dependabot security updates: unconfirmed\./);
  assert.equal(onRunner, DEPENDABOT_OUTCOME_LINES.declined, "the published line is the class's own, not one the section builds");
  assert.notEqual(line({ status: 0, stdout: "", stderr: "" }), onRunner, "an accepted answer is not a decline");
  assert.notEqual(line({ status: null, stdout: "", stderr: "gh is not installed" }), onRunner, "a caller that never reached the endpoint is not a decline either");
});

test("a mirrored prefix at another case is resolved through the index and said out loud", () => {
  // Mutation pin: compare against MIRRORED_PREFIX byte-for-byte. The rows below are then
  // published as first-party graphs with no note that the case disagreed.
  const entries = [{ path: "Tui/rikka/tools/termgrid/package-lock.json" }, { path: "workers/remote/package-lock.json" }];
  const mirror = resolveMirror(entries);
  assert.equal(mirror.prefix, "Tui/rikka/");
  assert.equal(mirror.folded, true);
  const text = '{ "resolved": "https://registry.npmmirror.com/a/-/a-1.tgz", "integrity": "sha512-aaa" }';
  const shaped = registryOriginSection("lockfile-registry-origin", "t", entries, () => text, mirror);
  assert.match(shaped.lines.join(" "), /matched case-folded/, "the case disagreement must be in the document, not in a comment");
  assert.ok(shaped.lines.some((line) => line.startsWith("- `Tui/rikka/tools/termgrid/package-lock.json` (mirrored tree)")));
  assert.match(shaped.lines.join(" "), /of them are first-party trees\./);
  assert.equal(resolveMirror([{ path: "TUI/rikka/Cargo.lock" }]).folded, false, "the index's own case is not a fold");
  assert.equal(resolveMirror([{ path: "Cargo.lock" }]).folded, false, "no mirrored tree at all is not a fold");
  const coverage = dependabotCoverage([{ path: ".github/dependabot.yml" }, ...entries], () => "version: 2\n", mirror);
  assert.deepEqual(coverage.mirrored, ["Tui/rikka/tools/termgrid/package-lock.json"], "the imported tree stays out of the unowned count");
});

test("a clean section says how much of the tree it actually read", () => {
  // A section that examined nothing is vacuously clean, which is the shape a truncated
  // index produces; the numbers a reader can grep for are the refusal's second half.
  const origin = registryOriginSection("lockfile-registry-origin", "t", [{ path: "notes.md" }], () => "");
  assert.equal(origin.state, CLEAN);
  assert.match(origin.lines.join(" "), /^0 tracked npm lockfile\(s\) were read from the index/);
  const stubs = stubSection("retired-tool-stubs", "t", [{ path: "notes.md" }], () => "");
  assert.equal(stubs.state, CLEAN);
  assert.match(stubs.lines.join(" "), /^0 tracked workflow\(s\) were read from the index/);
});

const postureBody = (over = {}) => SECTIONS.map((expected) => {
  if (expected.id === "cargo-deny-root") {
    return section(expected.id, expected.title, CLEAN, [
      `Ran in \`${over.dir || "."}\` against \`${over.lock || "Cargo.lock"}\`.`,
      `Version: ${over.deny || "cargo-deny 0.22.3"}; database ${over.head || "d1dd20eee77ca1ca60ed63d7bc9c0d1db691e284"} (${over.fresh || "fresh"}).`,
      `Summary: \`{"advisories":{"errors":${over.errors ?? 0},"warnings":0}}\`.`,
      `${over.warnings ?? 10} warning(s); the tool could have failed this job and did not.`,
    ]);
  }
  if (expected.id === "npm-advisory-desktop") {
    return section(expected.id, expected.title, over.npmState || CLEAN, [
      `Ran \`${over.client || "pnpm 12.10.1"} audit --json\` in \`GUI/desktop-tauri\` against \`GUI/desktop-tauri/pnpm-lock.yaml\`.`,
      `high: ${over.high ?? 0}`,
      "- `zod` `<4.6.6` — GHSA-mrhx-c7xc-m3w5 (high)",
    ], over.npmCount ?? null);
  }
  if (expected.id === "codeql-open-alerts") {
    return section(expected.id, expected.title, over.codeql || CLEAN, over.codeqlLines || ["The endpoint answered with an empty array across 1 page(s): asked, and nothing is open."], over.codeqlCount ?? null);
  }
  return section(expected.id, expected.title, CLEAN, ["Ran."]);
});

test("the drift comparison ignores the host and keeps everything that matters", () => {
  const here = renderReport(postureBody(), meta({ reviewed: "2026-12-18" }));
  const there = renderReport(
    postureBody({ deny: "cargo-deny 0.23.0", head: "9be074d0e6d0b70bcb0e1d2c1f9e2d4c8a6f3b21", fresh: "stale", errors: 4, warnings: 17, client: "pnpm 10.0.0", high: 2 }),
    meta({ sha: "f7e6d5c4b3a2918070605040302010ffe0d0c0b0", dirty: true, generated: "2026-12-20T09:00:00Z", reviewed: "2026-12-20", versions: { cargoDeny: "cargo-deny 0.23.0", node: "v22.11.0", gh: "gh version 2.99.0 (2026-09-01)" } }),
  );
  assert.notEqual(here, there, "harness: the two runs must differ somewhere outside the Run record");
  const host = driftComparison(here, there);
  assert.equal(host.drift.length, 0, `host noise was read as drift: ${host.drift.join("; ")}`);
  assert.equal(host.reconciled.length, SECTIONS.length, "every leg was witnessed on both sides");
  const moved = (change) => driftComparison(here, renderReport(postureBody(change), meta({ reviewed: "2026-12-18" })));
  assert.equal(moved({ lock: "Core/Cargo.lock" }).drift.length, 1, "a path that moved is drift");
  assert.match(moved({ lock: "Core/Cargo.lock" }).drift[0], /cargo-deny, kernel workspace/);
  const flipped = moved({ codeql: FINDINGS, codeqlCount: 136, codeqlLines: ["Open alerts: 136 (72 high / 64 critical).", "Recorded against: 136 on `refs/heads/main`."] });
  assert.equal(flipped.drift.length, 2, `clean to findings must be named twice: the section and the state table (${flipped.drift.join("; ")})`);
  const counted = moved({ npmState: FINDINGS, npmCount: 2, high: 2, errors: 9 });
  assert.equal(counted.drift.length, 2, "a section that stopped being clean is drift, and the table repeats it");
  assert.equal(normalizeDrift("State: `findings(3)`"), "State: `findings`");
  assert.equal(normalizeDrift("- cargo-deny 0.22.3 with pnpm 12.10.1 on node v24.0.0"), "- cargo-deny <version> with pnpm <version> on node <version>");
  assert.match(normalizeDrift("- `TUI/rikka` moved"), /TUI\/rikka/, "a path is never normalised away");
});

test("a leg the checking host could not ask about is skipped out loud, never assumed current", () => {
  const committed = renderReport(fullSections(), meta());
  const fresh = renderReport(
    fullSections().map((item) => (item.id === "codeql-open-alerts" ? titled("codeql-open-alerts", UNAVAILABLE, { lines: ["Reason: gh is not installed, so the alert count could not be asked for"] }) : item)),
    meta(),
  );
  const result = driftComparison(committed, fresh);
  assert.deepEqual(result.drift, [], `an unwitnessed leg was reported as disagreement: ${result.drift.join("; ")}`);
  assert.deepEqual(result.skipped, ["CodeQL open alert inventory"], "the skipped leg must be named, in the log, for the reader");
  assert.equal(result.reconciled.length, SECTIONS.length - 1);
  assert.equal(result.ok, true);
});

test("a drift check that reconciled nothing is a failure, not a green", () => {
  // Mutation pin: `ok: drift.length === 0`. A run whose whole tool set was missing then
  // reports success, which is the muted-check shape this lane keeps hitting.
  const committed = renderReport(fullSections(), meta());
  const fresh = renderReport(SECTIONS.map((expected) => titled(expected.id, UNAVAILABLE, { lines: ["Reason: nothing is installed on this host"] })), meta());
  const result = driftComparison(committed, fresh);
  assert.equal(result.drift.length, 0);
  assert.equal(result.skipped.length, SECTIONS.length);
  assert.equal(result.ok, false, "an unwitnessed comparison proved nothing");
});

test("a section that disappeared from the fresh render is drift, not a smaller document", () => {
  // Mutation pin: iterate only the headings present in both maps. A check that stops being
  // rendered — renamed, deleted, or gated off — then shrinks the comparison unnoticed.
  const committed = renderReport(fullSections(), meta());
  const at = committed.indexOf("### Retired tools");
  const gone = `${committed.slice(0, at).trimEnd()}\n`;
  assert.ok(at > 0 && gone !== committed, "harness: the section must be there to remove");
  const result = driftComparison(committed, gone);
  assert.equal(result.drift.length, 1, result.drift.join("; "));
  assert.match(result.drift[0], /rendered by only one of the two documents/);
  assert.equal(result.ok, false);
});

test("the document states what is machine-checked, and the workflow does what it says", () => {
  const document = renderReport(fullSections(), meta());
  assert.match(document, /## What is machine-checked, and how often/);
  assert.match(document, /Tuesday schedule/);
  assert.match(document, /reported as skipped rather/, "a skipped leg must be described as skipped, not as agreed");
  for (const id of RUNNER_BOUND) {
    const title = SECTIONS.find((expected) => expected.id === id).title;
    assert.ok(document.includes(title), `${title} is runner-bound but the document never names it`);
  }
  assert.match(document, /401/, "the reason a caller cannot read the inventory belongs in the document");
  assert.ok(!/holds no token|copied forward/.test(document), "the document may not claim a job cannot ask when the workflow gives it a caller");
  const workflow = readFileSync(new URL("../.github/workflows/security-posture.yml", import.meta.url), "utf8");
  assert.match(workflow, /^  security-events: read$/m, "the inventory is a platform question, so the job needs the permission that asks it");
  assert.match(workflow, /^ {4}env:\n {6}GH_TOKEN: \$\{\{ github\.token \}\}$/m, "gh finds no credential on a runner unless the job hands it one");
  assert.match(workflow, /^  contents: read$/m);
  assert.match(workflow, /^  schedule:$/m, "the posture lane must run on a schedule, not only on demand");
  assert.ok(!/^\s*continue-on-error:/m.test(workflow), "this lane exists because another one was muted that way");
  assert.ok(!/^\s*if: github\.event_name/m.test(workflow), "no step may run only on a manual trigger");
  const step = (workflow.split("- name: committed document is current")[1] || "").split("\n      - name:")[0];
  assert.ok(step.length > 0, "the drift step must exist");
  assert.ok(!/^ {8}if: /m.test(step), "a drift step gated behind workflow_dispatch is a check that never runs");
  assert.match(step, /SECURITY_REPORT_DRIFT: docs\/SECURITY_POSTURE\.md/);
  assert.match(workflow, /credential-leak-check\.mjs --docs/, "the published document is scanned by the scheduled job too");
});

test("the published document is scanned for credentials and cannot excuse itself", () => {
  // Mutation pin: add `md` to SOURCE_EXT (the fixture excuse universe). A credential that
  // leaked once into a committed document then buys immunity for every run after it.
  assert.ok(!SOURCE_EXT.test("SECURITY_POSTURE.md"), "markdown must not join the fixture excuse list");
  assert.ok(DOC_EXT.test("SECURITY_POSTURE.md"), "the published document must be scanned at all");
  assert.ok(SOURCE_EXT.test("security-report.mjs"));
  const leaked = documentLeaks(["docs/SECURITY_POSTURE.md"], () => "# Security posture\n\nState: `checked-clean`\n- Authorization: Bearer ghp_FAKEFAKEFAKEFAKEFAKE0123\n- AKIAABCDEFGHIJKLMNOP\n");
  assert.equal(leaked.size, 2, `a credential in the published document read as nothing: ${[...leaked.keys()]}`);
  for (const row of leaked.values()) assert.ok(!row.context.includes("ghp_FAKE") && !row.context.includes("AKIA"), "the finding must be a digest, never the value");
  assert.equal(documentLeaks(["docs/SECURITY_POSTURE.md"], () => "State: `checked-clean`\n- GHSA-mrhx-c7xc-m3w5 is not a credential\n").size, 0, "an advisory id must not read as a leak");
  assert.equal(checkDocuments(["docs/does-not-exist.md"], () => null), 1, "an unreadable published document is a failure, not a clean");
});
