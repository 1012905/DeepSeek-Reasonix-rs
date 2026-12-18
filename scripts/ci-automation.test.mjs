import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";

const workflow = (name) =>
  readFileSync(new URL(`../.github/workflows/${name}.yml`, import.meta.url), "utf8");
// A job's body is indented four spaces or more, so the next job-level key is
// the first line indented exactly two.
const job = (text, id) => {
  const start = text.indexOf(`\n  ${id}:`);
  assert.ok(start > 0, `workflow has no job ${id}`);
  const rest = text.slice(start + 1);
  const m = rest.slice(1).match(/\n {2}[a-zA-Z-]+:/);
  return m ? rest.slice(0, m.index + 1) : rest;
};

test("the PR automation gates every job to the event types each behavior owns", () => {
  const text = workflow("pr-gate-and-labels");
  // `pull_request_target` is blocked by GitHub's default policy on public
  // repositories, which is why this workflow ran zero jobs for 899 runs.
  assert.match(text, /^on:\n {2}pull_request:\n {4}types: \[opened, synchronize, reopened, edited\]/m);
  // The retired event may be named in prose — explaining the dead runs is the
  // point of the comment — but must never appear as a trigger key.
  assert.doesNotMatch(text, /^\s*-?\s*pull_request_target\s*:/m);
  // A fork's token is read-only, so every job here is confined to same-repo PRs.
  const sameRepo = /head\.repo\.full_name == github\.repository/;
  assert.match(job(text, "gate"), sameRepo);
  assert.match(job(text, "area-label"), sameRepo);
  assert.match(job(text, "version-label"), sameRepo);
  // The gate closes pull requests: opened only, never a fork-authored push.
  assert.match(job(text, "gate"), /if: github\.event\.action == 'opened'/);
  assert.match(job(text, "gate"), /cancel-in-progress: false/);
  // The labelers run on open and update; the version label also follows edits.
  assert.match(job(text, "area-label"), /if: github\.event\.action != 'edited'/);
  assert.match(job(text, "version-label"), /if: github\.event\.action != 'synchronize'/);
});

test("the PR automation never executes pull-request code", () => {
  const text = workflow("pr-gate-and-labels");
  assert.doesNotMatch(text, /head\.(sha|ref)|refs\/pull/);
  // Under `pull_request` a bare checkout lands on the merge commit, and the
  // step after it runs the gate script from that tree.
  assert.match(job(text, "gate"), /ref: \$\{\{ github\.base_ref \}\}/);
  const labelers = text.slice(text.indexOf("\n  area-label:"));
  assert.doesNotMatch(labelers, /actions\/checkout/);
  assert.match(text, /permissions:\n\s+contents: read\n\s+pull-requests: write/);
});

test("the PR version label names all three release lines, matching the issue forms", () => {
  const script = job(workflow("pr-gate-and-labels"), "version-label");
  assert.match(script, /v1: 'v1', studio: 'v3'/);
});

test("the issue automation splits the two labelers across the edited boundary", () => {
  const text = workflow("issue-labels");
  assert.match(text, /issues:\n\s+types: \[opened, reopened, edited\]/);
  assert.match(job(text, "classify"), /github\.event\.action == 'opened' \|\| github\.event\.action == 'reopened'/);
  assert.match(job(text, "version-label"), /github\.event\.action == 'opened' \|\| github\.event\.action == 'edited'/);
  assert.match(text, /permissions:\n\s+issues: write/);
  // The model credential is the classify job's alone.
  assert.match(job(text, "classify"), /DEEPSEEK_API_KEY/);
  assert.doesNotMatch(job(text, "version-label"), /DEEPSEEK_API_KEY/);
});

// The retired Go client's index: a bare `versions.json` is its name, so every
// pattern here excludes the rollback index the Rust client reads.
const retiredIndex = /(?<!studio-)versions\.json/;

test("the Studio release publishes the rollback index onto the channel release", () => {
  const text = workflow("release-studio-tauri");
  const publish = job(text, "publish");
  assert.match(publish, /bash scripts\/studio-versions-index\.sh merge "\$VERSION" "\$TAG" "\$CANDIDATE"/);
  assert.match(publish, /studio-versions\.json/);
  // The merged body is validated before it is uploaded and again after it is read
  // back, so a channel that cannot serve what was written stops the release.
  assert.match(publish, /node scripts\/validate-studio-versions-index\.mjs/);
  // The index rides the channel release, which the catalog step has to create first.
  assert.ok(
    publish.indexOf("Publish the update catalog on the channel release") <
      publish.indexOf("bash scripts/studio-versions-index.sh merge"),
    "the rollback index must be written after the channel release exists",
  );
});

test("the Studio release keeps the retired client's index unpublished", () => {
  const publish = job(workflow("release-studio-tauri"), "publish");
  assert.match(publish, /legacy_index="[^"]*(?<!studio-)versions\.json/);
  assert.match(publish, /::error::versions\.json must 404/);
  assert.match(publish, /if \[ "\$code" != "404" \]; then/);
  // Putting an asset at the retired name is what lets an old client auto-upgrade.
  assert.doesNotMatch(publish, /upload[^\n]*(?<!studio-)versions\.json/);
});

test("the Studio release renders its notes against the repository being released", () => {
  const publish = job(workflow("release-studio-tauri"), "publish");
  const steps = publish.split(/\r?\n/);
  const at = steps.findIndex((line) => line.trim() === "- name: Render version notes");
  assert.ok(at > 0, "the publish job no longer renders version notes");
  const next = steps.findIndex((line, index) => index > at && line.trim().startsWith("- name:"));
  const step = steps.slice(at, next).join("\n");
  // Credits follow the repository: a number that only exists here renders plain
  // when the renderer asks about the retired Go line instead.
  assert.match(step, /GITHUB_REPOSITORY: \$\{\{ github\.repository \}\}/);
});

test("both catalog writers hold the studio-catalog concurrency lock", () => {
  for (const name of ["release-studio-tauri", "withdraw-studio-version"]) {
    const text = workflow(name);
    assert.match(text, /^concurrency:\n {2}group: studio-catalog\n {2}cancel-in-progress: false/m, name);
  }
});

test("the withdraw workflow operates on the published index asset", () => {
  const text = workflow("withdraw-studio-version");
  const step = job(text, "withdraw");
  assert.match(step, /bash scripts\/studio-versions-index\.sh withdraw "\$VERSION" "\$REASON"/);
  assert.match(step, /bash scripts\/studio-versions-index\.sh restore "\$VERSION"/);
  // The retired asset name and GitHub's own latest slot are both wrong targets: the
  // index lives on the fixed channel release the script resolves.
  assert.doesNotMatch(text, retiredIndex);
  assert.doesNotMatch(step, /--json tagName/);
});

test("the catalog scripts that hold those guarantees run on CI", () => {
  const ci = readFileSync(new URL("../.github/workflows/ci.yml", import.meta.url), "utf8");
  for (const file of ["ci-automation.test.mjs", "withdraw-version.test.mjs", "studio-versions-index.test.mjs"]) {
    assert.ok(ci.includes(`scripts/${file}`), `ci.yml never runs scripts/${file}`);
  }
});
