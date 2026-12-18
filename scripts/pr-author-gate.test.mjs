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
