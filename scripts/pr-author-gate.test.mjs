import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import test from "node:test";
import { CLOSING_COMMENT, decide, parseAllowlist, run } from "./pr-author-gate.mjs";

const allowlist = "# comment\nLancy69\n\n  kevin9327  \n";
const event = (login, association = "NONE", type = "User") => ({
  pull_request: { number: 7, author_association: association, user: { login, type } },
});
const harness = () => {
  const calls = [];
  return { calls, exec: (args, input) => { calls.push({ args, input }); return ""; } };
};
const go = (e, h) => run({ event: e, repository: "o/r", allowlist, exec: h.exec, log: () => {} });

test("the allowlist ignores comments and blanks and matches case-insensitively", () => {
  assert.deepEqual([...parseAllowlist(allowlist)], ["lancy69", "kevin9327"]);
  assert.equal(go(event("LANCY69", "CONTRIBUTOR"), harness()), "allow");
  assert.equal(go(event("kevin9327", "FIRST_TIME_CONTRIBUTOR"), harness()), "allow");
});

for (const association of ["OWNER", "MEMBER", "COLLABORATOR"]) {
  test(`${association} is never gated`, () => {
    const h = harness();
    assert.equal(go(event("maintainer", association), h), "allow");
    assert.deepEqual(h.calls, []);
  });
}

test("a bot such as dependabot is never gated", () => {
  const h = harness();
  assert.equal(go(event("dependabot[bot]", "NONE", "Bot"), h), "allow");
  assert.deepEqual(h.calls, []);
});

for (const association of ["CONTRIBUTOR", "FIRST_TIME_CONTRIBUTOR", "FIRST_TIMER", "NONE", "MANNEQUIN"]) {
  test(`${association} who is not on the list is commented and closed, whatever their history`, () => {
    const h = harness();
    assert.equal(go(event("someone-else", association), h), "close");
    assert.deepEqual(h.calls.map((c) => c.args.slice(0, 3)), [["pr", "comment", "7"], ["pr", "close", "7"]]);
    assert.equal(h.calls[0].input, CLOSING_COMMENT);
  });
}

test("decide admits only maintainers, bots and listed logins", () => {
  const allowed = new Set(["a"]);
  assert.equal(decide({ association: "NONE", authorType: "User", login: "A", allowed }), "allow");
  assert.equal(decide({ association: "CONTRIBUTOR", authorType: "User", login: "b", allowed }), "close");
});

test("the shipped allowlist parses and the workflow is safe", () => {
  assert.ok(parseAllowlist(readFileSync(new URL("../.github/pr-authors.txt", import.meta.url), "utf8")).size >= 1);
  const text = readFileSync(new URL("../.github/workflows/pr-gate-and-labels.yml", import.meta.url), "utf8");
  assert.match(text, /^on:\n {2}pull_request:\n {4}types: \[opened, synchronize, reopened, edited\]/m);
  // Named in the header comment to explain the dead runs, never triggered on.
  assert.doesNotMatch(text, /^\s*-?\s*pull_request_target\s*:/m);
  assert.doesNotMatch(text, /head\.(sha|ref)|refs\/pull/);
  // The gate executes the script it just checked out, so the checkout must be
  // the base ref: under `pull_request` a bare checkout lands on the merge commit.
  assert.match(text, /ref: \$\{\{ github\.base_ref \}\}/);
  assert.match(text, /permissions:\n\s+contents: read\n\s+pull-requests: write/);
  assert.match(text, /node scripts\/pr-author-gate\.mjs/);
  // The gate closes pull requests, so it may run only when one opens — never
  // on synchronize, whose push a fork author controls.
  const gate = text.slice(text.indexOf("\n  gate:"), text.indexOf("\n  area-label:"));
  assert.match(gate, /if: github\.event\.action == 'opened'/);
  // A fork's token is read-only, and a fork-authored close would be a surprise:
  // the whole workflow is confined to pull requests from this repository.
  assert.match(gate, /head\.repo\.full_name == github\.repository/);
  // The labeler and the version label never check anything out.
  const labelers = text.slice(text.indexOf("\n  area-label:"));
  assert.doesNotMatch(labelers, /actions\/checkout/);
});

// The verdict this script reaches is only as honest as the tree it was read
// from, so the two tests below hold the checkout that produced that tree.
const gateWorkflow = () =>
  readFileSync(new URL("../.github/workflows/pr-gate-and-labels.yml", import.meta.url), "utf8");
// A step starts at a line indented six spaces with a dash; splitting there gives
// each step's whole block, so a pin is checked in the step that needs it.
const stepsOf = (body) =>
  body.split(/\r?\n(?= {6}- )/).filter((step) => step.startsWith("      - "));
// YAML quoting and folding are cosmetic — the same fetch survives being written
// several ways. Strip the decorative characters to leave one spelling to ban.
const flattened = (text) => text.replace(/[\s"'`\\]/g, "");

test("the gate job checks one tree out, pinned, and holds it until the gate runs", () => {
  const text = gateWorkflow();
  const gate = text.slice(text.indexOf("\n  gate:"), text.indexOf("\n  area-label:"));
  const steps = stepsOf(gate);
  // Exactly one checkout, counted on the `uses:` line so that a remark naming
  // the action cannot inflate it. A second bare checkout after the pinned one
  // lands back on the merge commit, and this script then decides the close from
  // the contributor's copy of itself and of .github/pr-authors.txt, with the
  // job still holding pull-requests: write.
  const checkouts = steps.filter((step) => /uses:\s*actions\/checkout/.test(step));
  assert.equal(checkouts.length, 1, "the gate job must check out exactly one tree");
  // Both pins belong in that step's own with: block: a job-level or env-level
  // copy of either leaves this checkout bare.
  const pinned = checkouts[0].split(/^ {8}with:\r?\n/m)[1];
  assert.ok(pinned, "the gate's checkout step has no with: block to pin");
  assert.match(pinned, /^ +ref:\s*\$\{\{\s*github\.base_ref\s*\}\}/m);
  assert.match(pinned, /^ +persist-credentials:\s*false\s*$/m);
  // One ref key only: YAML lets a repeated key win, so a second `ref:` under the
  // pinned one would silently retarget the checkout at the merge commit.
  assert.equal(pinned.match(/^ +ref:/gm).length, 1, "the checkout step pins more than one ref");
  // Ordering carries the rest of the property: fetch the base branch, then let a
  // step reset the workspace, and the gate still reads the contributor's code.
  const checkoutAt = steps.indexOf(checkouts[0]);
  const gateAt = steps.findIndex((step) => /run:\s*node scripts\/pr-author-gate\.mjs/.test(step));
  assert.ok(gateAt > -1, "the gate job never runs this script");
  assert.ok(checkoutAt < gateAt, "the gate runs before its tree is checked out");
  for (const step of steps.slice(checkoutAt + 1, gateAt)) {
    assert.doesNotMatch(step, /uses:/, "a step in between can swap the gate's tree");
    assert.doesNotMatch(step, /checkout|fetch|\bgit\b/, "the tree must survive until the gate reads it");
  }
});

test("nothing in the workflow reaches for a pull-request ref", () => {
  const text = gateWorkflow();
  // The event's head metadata is fine to read — that is how the jobs stay
  // same-repo only. What must never appear is a step that hands the runner the
  // contributor's tree: the raw pull ref, the head commit or branch, or a clone
  // deep enough to fetch one afterwards.
  for (const hay of [text, flattened(text)]) {
    assert.doesNotMatch(hay, /refs\s*\/\s*(pull|merge)/i);
    assert.doesNotMatch(hay, /head\s*[._]\s*(sha|ref|clone)/i);
    assert.doesNotMatch(hay, /fetch[\s_-]*depth/i);
  }
  // Named in prose to explain the dead runs, never triggered on.
  assert.doesNotMatch(text, /^\s*-?\s*pull_request_target\s*:/m);
});
