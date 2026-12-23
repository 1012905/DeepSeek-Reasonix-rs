import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { renderTable, selectTop } from "./update-acknowledgments.mjs";
import { thanksExclusions } from "./release-credits.mjs";

const person = (login, contributions) => ({ login, type: "User", contributions, html_url: `https://github.com/${login}` });

function fixture() {
  const rows = [
    person("esengine", 900),
    { type: "Anonymous", name: "yhh", email: "", contributions: 800 },
    { type: "Anonymous", name: "reasonix", email: "", contributions: 700 },
    { type: "Anonymous", name: "merge-order-check", email: "", contributions: 600 },
    { login: "dependabot[bot]", type: "Bot", contributions: 500, html_url: "https://github.com/apps/dependabot" },
    { type: "Anonymous", name: "Some Person", email: "", contributions: 450 },
  ];
  for (let i = 0; i < 24; i += 1) rows.push(person(`user${String(i).padStart(2, "0")}`, 400 - i));
  rows.push(person("zed", 400 - 23), person("amy", 400 - 23));
  return rows;
}

const excluded = thanksExclusions("esengine/DeepSeek-Reasonix", {});

test("owner, alias, tool identity, bot and unlinked anonymous entries are left out", () => {
  const top = selectTop(fixture(), excluded);
  const labels = top.map((row) => row.login);
  for (const gone of ["esengine", "yhh", "reasonix", "merge-order-check", "dependabot[bot]", "Some Person"]) {
    assert.ok(!labels.includes(gone), gone);
  }
  assert.ok(top.every((row) => row.login && row.url));
});

test("the cap applies after filtering, so the table stays 20 long", () => {
  const top = selectTop(fixture(), excluded);
  assert.equal(top.length, 20);
  assert.deepEqual(top.map((row) => row.rank), Array.from({ length: 20 }, (_, i) => i + 1));
  assert.equal(top[0].login, "user00");
});

test("order is by commits, ties by login, whatever order the API answered in", () => {
  const rows = [person("b", 5), person("a", 5), person("top", 9)];
  assert.deepEqual(selectTop(rows, excluded).map((row) => row.login), ["top", "a", "b"]);
  assert.deepEqual(selectTop([...rows].reverse(), excluded), selectTop(rows, excluded));
});

test("a declared name is excluded case-insensitively, as a login too", () => {
  const rows = [person("ESENGINE", 9), person("Reasonix", 8), person("ok", 1)];
  assert.deepEqual(selectTop(rows, excluded).map((row) => row.login), ["ok"]);
});

test("rendering is idempotent and a pure function of the rows", () => {
  const table = renderTable(selectTop(fixture(), excluded));
  assert.equal(table, renderTable(selectTop(fixture(), excluded)));
  assert.equal(table.split("\n").length, 2 + 5 + 2);
});

// Nothing outside this file holds the job's contract: the schedule cannot land what it
// regenerates, so the workflow text is the only place its read-only shape is recorded,
// and a widening edit would otherwise merge as an unremarkable CI change.
const workflowText = () => readFileSync(new URL("../.github/workflows/update-acknowledgments.yml", import.meta.url), "utf8");

const grants = (text) => {
  const block = text.match(/^permissions:\n((?: {2}\S[^\n]*\n?)+)/m);
  return block ? block[1].trimEnd().split("\n").map((line) => line.trim()) : [];
};

const writePaths = (text) =>
  ["git push", "git commit", "git config user.", "create-pull-request", "peter-evans", "pull-requests:", "ACKNOWLEDGMENTS_TOKEN", "GITHUB_REF"]
    .filter((write) => text.includes(write));

const REQUIRED_VERDICT = [
  "node scripts/update-acknowledgments.mjs",
  "git diff --quiet -- README.md README.zh-CN.md",
  "git --no-pager diff -- README.md README.zh-CN.md",
  "Refresh: GITHUB_TOKEN=",
  "exit 1",
];
const missingVerdict = (text) => REQUIRED_VERDICT.filter((part) => !text.includes(part));

test("the scheduled job verifies drift and keeps no write path", () => {
  const text = workflowText();
  assert.deepEqual(grants(text), ["contents: read"], "the job holds a grant a verifier does not need");
  assert.deepEqual(writePaths(text), [], `the verifier can still write: ${writePaths(text).join(", ")}`);
  assert.deepEqual(missingVerdict(text), [], `the verdict is incomplete: ${missingVerdict(text).join(" | ")}`);
  assert.match(text, /^ +persist-credentials: false$/m, "the checkout keeps push credentials");
});

test("the job runs on a schedule and nothing can gate the deciding step away", () => {
  const text = workflowText();
  assert.match(text, /^ {2}schedule:\n {4}- cron: '\d+ \d+ \* \* \d+'$/m, "no cron, so no drift is ever read");
  assert.match(text, /^ {2}workflow_dispatch:$/m, "a maintainer cannot run the check on demand");
  assert.match(
    text,
    /^ {4}if: github\.repository == '1012905\/DeepSeek-Reasonix-rs' \|\| github\.repository == 'esengine\/DeepSeek-Reasonix'$/m,
    "the repository guard no longer names both repositories",
  );
  assert.match(text, /^ {4}timeout-minutes: \d+$/m, "no ceiling, so a hung fetch holds a runner");
});

test("both halves of the verifier pin can fail", () => {
  const base = workflowText();
  assert.notDeepEqual(grants(base.replace("contents: read", "contents: write")), ["contents: read"]);
  const pusher = base.replace("          exit 1", "          git push origin HEAD:main\n          exit 1");
  assert.deepEqual(writePaths(pusher), ["git push"], "a push step slips past the write ban");
  const blind = base.replace("git diff --quiet -- README.md README.zh-CN.md", "true");
  assert.deepEqual(missingVerdict(blind), ["git diff --quiet -- README.md README.zh-CN.md"], "the pin passes without a comparison");
});
