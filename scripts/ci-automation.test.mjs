import assert from "node:assert/strict";
import { readFileSync, readdirSync, existsSync } from "node:fs";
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
// A step starts at a line indented six spaces with a dash, so splitting there
// hands back each step's whole block. That is what lets a pin be checked inside
// the step that needs it instead of anywhere in the job.
const stepsOf = (body) =>
  body.split(/\r?\n(?= {6}- )/).filter((step) => step.startsWith("      - "));
// YAML quoting, folding and indentation are cosmetic: the same fetch can be
// written several ways and still reach the runner intact. Stripping the
// decorative characters leaves one spelling for a ban to catch.
const flattened = (text) => text.replace(/[\s"'`\\]/g, "");
// Where a command actually runs: which step block it is in, and which command line
// inside that block. Comments are dropped, because a remark that quotes a command is
// not the command — the same reason the ordering pins below read step blocks instead
// of the file. A rank compares as [step, line], so "the read-back follows the write"
// holds whether the two share a step or sit in two of them.
const commandLines = (steps) =>
  steps.map((step) =>
    step
      .split(/\r?\n/)
      .filter((line) => !/^\s*#/.test(line))
      .map((line) => line.trim()),
  );
const rank = (lines, re) => {
  for (const [i, body] of lines.entries()) {
    const at = body.findIndex((line) => re.test(line));
    if (at > -1) return [i, at];
  }
  return null;
};
const runsAfter = (a, b) => a[0] > b[0] || (a[0] === b[0] && a[1] > b[1]);
// Comment lines carry the prose that explains a pipeline — including the prose that names
// what it no longer does. The addresses and keys a run can actually execute are the ones a
// ban has to keep honest, so every ban below reads the code of the file, not the file.
const code = (text) =>
  text
    .split(/\r?\n/)
    .filter((line) => !/^\s*#/.test(line))
    .join("\n");
// A scalar's quoting is cosmetic: `ref: ${{ github.base_ref }}` and
// `ref: "${{ github.base_ref }}"` are the same fetch, and a pin that reads one spelling
// goes red on the other.
const scalar = (raw) => raw.trim().replace(/^["'](.*)["']$/, "$1").trim();
const scalarOf = (body, key) => {
  const found = body.match(new RegExp(`^[ \\t]*${key}:[ \\t]*(.*)$`, "m"));
  return found ? scalar(found[1]) : null;
};
// A sequence's members, from either spelling the runner accepts: the flow list on the key's
// own line, or a block sequence indented under it.
const sequenceOf = (body, key) => {
  const lines = body.split(/\r?\n/);
  const at = lines.findIndex((line) => new RegExp(`^[ \\t]*${key}:`).test(line));
  assert.ok(at > -1, `this block has no ${key}: key`);
  const inline = lines[at].match(/:[ \t]*\[([^\]]*)\][ \t]*$/);
  if (inline) return inline[1].split(",").map(scalar).filter((value) => value !== "");
  const items = [];
  for (const line of lines.slice(at + 1)) {
    if (!line.trim() || /^\s*#/.test(line)) continue;
    const item = line.match(/^[ \t]+-[ \t]+(.+?)[ \t]*$/);
    if (!item) break;
    items.push(scalar(item[1]));
  }
  return items;
};
// One event's trigger block: the `on:` mapping's own entry for it, up to the next event key,
// so a `pull_request:` under some other mapping cannot be read as the trigger.
const trigger = (text, event) => {
  const lines = code(text).split(/\r?\n/);
  const on = lines.findIndex((line) => /^on:/.test(line));
  assert.ok(on > -1, "the workflow declares no on: block");
  const block = [];
  for (const line of lines.slice(on + 1)) {
    if (/^\S/.test(line)) break;
    block.push(line);
  }
  const at = block.findIndex((line) => new RegExp(`^ {2}${event}:`).test(line));
  assert.ok(at > -1, `the workflow never triggers on ${event}`);
  const body = [];
  for (const line of block.slice(at + 1)) {
    if (/^ {2}\S/.test(line)) break;
    body.push(line);
  }
  return body.join("\n");
};

test("the PR automation gates every job to the event types each behavior owns", () => {
  const text = workflow("pr-gate-and-labels");
  // `pull_request_target` is blocked by GitHub's default policy on public
  // repositories, which is why every run of it from run 319 (2026-12-02) on
  // produced zero jobs — the 318 runs before that date did run.
  // The set of types, read out of the trigger: which ones a behavior owns is the rule, and
  // whether the list is written as a flow sequence or a block one is the file's business.
  assert.deepEqual(
    sequenceOf(trigger(text, "pull_request"), "types").sort(),
    ["edited", "opened", "reopened", "synchronize"],
    "the pull_request trigger no longer owns exactly these four event types",
  );
  // The retired event may be named in prose — explaining the dead runs is the
  // point of the comment — but must never appear as a trigger key.
  assert.doesNotMatch(code(text), /^\s*-?\s*pull_request_target\s*:/m);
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
  // Naming the head ref is how this file explains the hole; handing it to the runner is the
  // hole, so the ban reads the lines the runner executes.
  for (const hay of [code(text), flattened(code(text))]) {
    assert.doesNotMatch(hay, /head\.(sha|ref)|refs\/pull/);
  }
  // Under `pull_request` a bare checkout lands on the merge commit, and the
  // step after it runs the gate script from that tree. The value of the checkout step's own
  // `ref:` key, because quoting a scalar is not the regression this is looking for.
  const checkout = stepsOf(job(text, "gate")).find((step) => /uses:\s*actions\/checkout/.test(step));
  assert.ok(checkout, "the gate job checks no tree out");
  assert.equal(scalarOf(checkout, "ref"), "${{ github.base_ref }}");
  const labelers = code(text.slice(text.indexOf("\n  area-label:")));
  assert.doesNotMatch(labelers, /actions\/checkout/);
  assert.match(text, /permissions:\n\s+contents: read\n\s+pull-requests: write/);
});

test("the gate job checks one tree out, pinned, and holds that tree to the gate", () => {
  const steps = stepsOf(job(workflow("pr-gate-and-labels"), "gate"));
  // Exactly one checkout, counted on the `uses:` line so a remark that names
  // the action cannot inflate it. A second bare checkout after the pinned one
  // lands back on the merge commit, and the next step runs the contributor's
  // copy of pr-author-gate.mjs and their copy of .github/pr-authors.txt while
  // the job still holds pull-requests: write.
  const checkouts = steps.filter((step) => /uses:\s*actions\/checkout/.test(step));
  assert.equal(checkouts.length, 1, "the gate job must check out exactly one tree");
  // Both pins belong in that step's own with: block; a job-level or env-level
  // copy of either leaves the checkout bare.
  const pinned = checkouts[0].split(/^ {8}with:\r?\n/m)[1];
  assert.ok(pinned, "the gate's checkout step has no with: block to pin");
  assert.equal(scalarOf(pinned, "ref"), "${{ github.base_ref }}", "the checkout no longer pins the base ref");
  assert.match(pinned, /^ +persist-credentials:\s*false\s*$/m);
  // One ref key only: a repeated YAML key wins over the earlier one, so a second
  // `ref:` beneath the pinned one would retarget this checkout at the merge commit.
  assert.equal(pinned.match(/^ +ref:/gm).length, 1, "the checkout step pins more than one ref");
  // Ordering carries the rest of the property: checking the base branch out and
  // then letting a step reset the workspace before the gate runs is the same hole.
  const checkoutAt = steps.indexOf(checkouts[0]);
  const gateAt = steps.findIndex((step) => /run:\s*node scripts\/pr-author-gate\.mjs/.test(step));
  assert.ok(gateAt > -1, "the gate job never runs scripts/pr-author-gate.mjs");
  assert.ok(checkoutAt < gateAt, "the gate runs before the tree it executes is checked out");
  for (const step of steps.slice(checkoutAt + 1, gateAt)) {
    const body = code(step);
    assert.doesNotMatch(body, /uses:/, "a step between the checkout and the gate can swap its tree");
    assert.doesNotMatch(body, /checkout|fetch|\bgit\b/, "the gate's tree must survive until it runs");
  }
});

test("no step anywhere in the PR automation reaches for a pull-request ref", () => {
  const text = workflow("pr-gate-and-labels");
  // Reading the event's head metadata is not the danger — that is how the jobs
  // stay same-repo only. What must never appear is a step that hands the runner
  // the contributor's tree: the raw pull ref, the head commit or branch, or a
  // clone deep enough to fetch either afterwards.
  for (const hay of [code(text), flattened(code(text))]) {
    assert.doesNotMatch(hay, /refs\s*\/\s*(pull|merge)/i);
    assert.doesNotMatch(hay, /head\s*[._]\s*(sha|ref|clone)/i);
    assert.doesNotMatch(hay, /fetch[\s_-]*depth/i);
  }
  // The retired event stays explainable in prose and untriggerable as a key.
  assert.doesNotMatch(code(text), /^\s*-?\s*pull_request_target\s*:/m);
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
  assert.doesNotMatch(code(job(text, "version-label")), /DEEPSEEK_API_KEY/);
});

// The retired Go client's index: a bare `versions.json` is its name, so every
// pattern here excludes the rollback index the Rust client reads.
const retiredIndex = /(?<!studio-)versions\.json/;
// The channel branch, spelled as a branch and not as the prefix of a script or
// manifest name: `studio-update-channel.sh` and `studio-update-manifest.mjs`
// share the first words with it, so the lookahead keeps them out of the count.
const branchLiteral = /studio-update(?![-.\w])/g;
// Where a workflow states the branch it writes. Anchored at end of line on purpose:
// a loose match lets `CHANNEL_BRANCH: studio-update-beta` read as a correct pin, and
// a workflow pointed at a branch the client never reads is the whole failure mode.
const branchPins = (text) => text.match(/^ +CHANNEL_BRANCH: .*$/gm) ?? [];
const branchPin = /^\s+CHANNEL_BRANCH:\s*studio-update\s*$/m;

test("the Studio release publishes the rollback index onto the channel branch", () => {
  const text = workflow("release-studio-tauri");
  const publish = job(text, "publish");
  assert.match(publish, /bash scripts\/studio-versions-index\.sh merge "\$VERSION" "\$TAG" "\$CANDIDATE"/);
  assert.match(publish, /studio-versions\.json/);
  // The workflow's own read-back: the self-check validates the document it downloaded from
  // the public address. The merged body and the branch's copy of it are validated inside
  // studio-versions-index.sh, and pinned in that file's suite — an assertion over this job's
  // text is satisfied by the call below and says nothing about the other two.
  assert.match(
    publish,
    /node scripts\/validate-studio-versions-index\.mjs "\$RUNNER_TEMP\/studio-versions\.json" "\$\{VERSION#v\}" "\$TAG"/,
  );
  // The catalog and the index share one address, so one script owns the transport
  // and the release pipeline never invents a second place to put a document.
  assert.match(publish, /bash scripts\/studio-update-channel\.sh publish dist latest\.json/);
  assert.match(publish, /bash scripts\/studio-update-channel\.sh url/);
  // A document channel is a branch and not a release: a release holding no
  // download and no note is what the maintainer deleted, so nothing here may
  // recreate one — neither by naming it nor by handing a catalog tag to `gh`.
  assert.doesNotMatch(code(text), /studio-update-catalog/);
  assert.doesNotMatch(code(publish), /CATALOG/);
  // The version release is the only release this job writes, so a channel document
  // cannot quietly gain a release of its own again: every `gh release` argument here
  // is the tag being shipped, and nothing else.
  const releaseTargets = [...publish.matchAll(/^ +gh release (?:create|edit|upload|view) "([^"]+)"/gm)].map((m) => m[1]);
  assert.ok(releaseTargets.length > 0, "the publish job writes no release at all");
  assert.deepEqual([...new Set(releaseTargets)], ["$TAG"], "a second release target reappears in the publish job");
  assert.match(text, branchPin);
  assert.match(text, /contents: write/);
  // Ordering is the whole guarantee: the index script refuses to merge against a
  // branch nobody has created yet, so the catalog step must come first. Checked on
  // step blocks, because a comment that quotes either command would satisfy a
  // plain indexOf pair.
  const steps = stepsOf(publish);
  const channelAt = steps.findIndex((step) => /studio-update-channel\.sh publish/.test(step));
  const indexAt = steps.findIndex((step) => /studio-versions-index\.sh merge/.test(step));
  assert.ok(channelAt > -1, "no step publishes onto the channel branch");
  assert.ok(indexAt > -1, "no step merges the rollback index");
  assert.match(
    steps[channelAt],
    /^ {6}- name: Publish the update catalog on the channel branch/,
    "the catalog step no longer says it writes the channel branch",
  );
  assert.ok(channelAt < indexAt, "the rollback index must be written after the channel branch exists");
});

// studio-update-channel.sh carries a rule in its own header: a write is not done
// until the public address serves the bytes. The verb that enforces it existed with
// eighteen tests behind it and was called by no workflow — `grep -n
// "studio-update-channel.sh verify" .github/workflows/*.yml` answered nothing — so
// the release path published the catalog and then believed a single un-busted curl
// about an address that is eventually consistent. These two tests are what keeps
// that guarantee wired up.
test("the Studio release reads the channel catalog back through the transport", () => {
  const publish = job(workflow("release-studio-tauri"), "publish");
  const lines = commandLines(stepsOf(publish));
  const published = rank(lines, /^bash scripts\/studio-update-channel\.sh publish dist latest\.json$/);
  assert.ok(published, "the catalog is no longer published onto the channel by the transport");
  // The read-back is the transport's own `verify`, not a curl written here: the script
  // is what owns the cache-bust and the propagation allowance, so the release cannot
  // drift away from the address an installed client reads.
  const readBack = rank(lines, /^bash scripts\/studio-update-channel\.sh verify latest\.json "?\S*latest\.json"?$/);
  assert.ok(
    readBack,
    "latest.json is published to the channel and never read back through the transport",
  );
  assert.ok(runsAfter(readBack, published), "the channel catalog is verified before the step that writes it");
  // Compared against the bytes this release published, which is the file the write
  // took. Any other operand proves the channel serves something.
  assert.match(lines[readBack[0]][readBack[1]], /dist\/latest\.json$/, "the read-back compares bytes other than the ones published");
  // Before the rollback index, too: a channel that will not serve the catalog is
  // already a broken release, and the index merge cannot fix that document.
  const indexAt = rank(lines, /^git tag -l 'studio-v\*' \| bash scripts\/studio-versions-index\.sh merge/);
  assert.ok(indexAt, "no step merges the rollback index");
  assert.ok(runsAfter(indexAt, readBack), "the rollback index is written before the catalog is verified");
});

test("the post-publish self-check never asks a channel address once and unbusted", () => {
  const publish = job(workflow("release-studio-tauri"), "publish");
  const steps = stepsOf(publish);
  const at = steps.findIndex((step) => /^ {6}- name: Post-publish catalog self-check/.test(step));
  assert.ok(at > -1, "the publish job no longer runs a post-publish catalog self-check");
  const step = code(steps[at]);
  const probes = step.split(/\r?\n/).filter((line) => /\bcurl\b/.test(line));
  assert.ok(probes.length >= 2, `the self-check makes ${probes.length} channel probes, expected the two documents and the retired name`);
  /**
   * The query an address carries into curl, read from either place the step may write it: in
   * the request itself, or in the binding of the variable the request asks, because the
   * retired probe hands curl the transport's own address rebound on every attempt. What must
   * never appear is an address that reaches curl untouched.
   */
  const carried = (line) => {
    const direct = line.match(/\?([^"]*)/);
    if (direct) return direct[1];
    for (const name of [...line.matchAll(/\$\{?(\w+)\}?/g)].map((m) => m[1])) {
      for (const bound of step.matchAll(new RegExp(`^\\s*${name}="([^"]*)"`, "gm"))) {
        const mark = bound[1].indexOf("?");
        if (mark > -1) return bound[1].slice(mark + 1);
      }
    }
    return "";
  };
  // What the key is called is the step's business; a bust that hands back the same string on
  // every attempt is not one, because the retry then re-reads the entry that served the lag.
  const perAttempt = (value) => /\$\{?(?:RANDOM|tried)/.test(value);
  // One un-busted curl against a path written moments ago is the false red this pins
  // out: raw.githubusercontent is eventually consistent after a contents-API write, so
  // the release stops on a publish that succeeded.
  for (const line of probes) {
    assert.ok(perAttempt(carried(line)), `single-shot unbusted channel probe: ${line.trim()}`);
    // Handing curl the live address itself is the same defect one line further out.
    assert.doesNotMatch(line, /"\$(?:latest|index)"/, `curl is given the bare channel address: ${line.trim()}`);
  }
  // The retired probe keeps its meaning however the bust is spelled: it rebinds the address
  // the transport printed, inside the loop, and the status is decided after it.
  const lines = step.split(/\r?\n/);
  const from = lines.findIndex(
    (line) => /^\s*legacy_index="\$\{?legacy_base\}?\?[^"]*"/.test(line) && perAttempt(line),
  );
  assert.ok(from > -1, "the retired-index probe no longer rebases the transport's address on a per-attempt bust");
  const decided = lines.findIndex((line, i) => i > from && /if \[ "\$code" != "404" \]/.test(line));
  assert.ok(decided > from, "the retired index is probed without a status decision");
  const legacy = lines.slice(from, decided).join("\n");
  // The allowance is the one the transport reads, not a knob invented here, and both
  // loops wait on it: a change to the propagation window lands on every channel read.
  assert.match(step, /tries="\$\{CHANNEL_VERIFY_TRIES:-\d+\}"/, "the self-check invents its own retry count");
  assert.match(step, /lag="\$\{CHANNEL_VERIFY_WAIT:-\d+\}"/, "the self-check invents its own wait");
  assert.equal(
    (step.match(/while \[ "\$tried" -le "\$tries" \]/g) ?? []).length,
    probes.length,
    "a channel probe is asked once instead of being retried on the shared allowance",
  );
  assert.equal(
    (step.match(/sleep "\$lag"/g) ?? []).length,
    probes.length,
    "a retry loop waits on something other than the shared allowance",
  );
  // The 404 check keeps its meaning: it retries until the address answers 404 — which
  // is how a body cached before the retirement is argued with — and still stops the
  // release on any other status once the allowance runs out.
  assert.match(legacy, /\[ "\$code" = "404" \]/, "a stale cached 200 decides the retired-index check on one answer");
  assert.match(legacy, /sleep "\$lag"/, "the retired-index probe has no propagation allowance");
});

// The self-check's `pull` downloaded a body and asked only that it be non-empty. That is
// not the claim the step makes: a CDN error page is non-empty, and so is a document cached
// before the write landed. The transport's own `verify` compares bytes with `cmp`, and the
// release probe has to hold itself to the standard it publishes under.
test("the post-publish self-check compares the bytes it downloads", () => {
  const publish = job(workflow("release-studio-tauri"), "publish");
  const steps = stepsOf(publish);
  const at = steps.findIndex((step) => /^ {6}- name: Post-publish catalog self-check/.test(step));
  assert.ok(at > -1, "the publish job no longer runs a post-publish catalog self-check");
  const step = code(steps[at]);
  assert.match(step, /^\s+pull\(\) \{$/m, "the step no longer routes its channel reads through one probe");
  // The expected file is an operand, so the probe cannot be taught to trust any body again
  // by a caller that simply leaves it out — and it stays optional, because this job holds
  // the rollback index only inside the merge step's own scratch directory.
  assert.match(
    step,
    /\[ \$# -lt 3 \] \|\| cmp -s "\$2" "\$3"/,
    "a download is accepted on being non-empty instead of on matching the published bytes",
  );
  assert.match(step, /local tried=1 short=1/, "a probe that never answered can be reported as a byte mismatch");
  assert.match(step, /return "\$short"/, "the probe collapses its two distinct failures into one");
  const calls = commandLines([steps[at]])[0].filter((line) => /^if ! pull /.test(line));
  assert.equal(calls.length, 2, `the step probes ${calls.length} channel documents, expected the catalog and the index`);
  assert.match(
    calls[0],
    /^if ! pull "\$latest" "\$RUNNER_TEMP\/latest\.json" dist\/latest\.json; then$/,
    "latest.json is not compared against the file this job published onto the channel",
  );
  assert.match(calls[1], /^if ! pull "\$index" "\$RUNNER_TEMP\/studio-versions\.json"; then$/);
  // A mismatch stops the release, and says what stopped it.
  assert.match(step, /::error::\$CHANNEL_BRANCH does not serve the latest\.json this job published for \$TAG/);
  // …and the retired probe keeps the semantics that were already right: pre-set status,
  // `|| code=000` so a probe that cannot be made cannot abort the step, one decision after
  // the loop.
  assert.match(step, /code=000\n\s+tried=1/, "the retired-index probe lost its no-answer default");
  assert.match(step, /-w '%\{http_code\}' "\$legacy_index"\)" \|\| code=000/);
});

// Nothing in the pipeline used to connect the address the transport writes to with the
// address the shipped binary reads. The transport composes its own out of
// GITHUB_REPOSITORY, CHANNEL_BRANCH and RAW_HOST — all three movable from a dispatch —
// while CATALOG_URL and INDEX_URL are compiled in at build time, so a run that points the
// writer anywhere else publishes a channel nobody asks about, and reports it green.
test("the release job asserts the channel it writes is the channel the client reads", () => {
  const publish = job(workflow("release-studio-tauri"), "publish");
  const steps = stepsOf(publish);
  const at = steps.findIndex((step) => /^ {6}- name: Post-publish catalog self-check/.test(step));
  const step = code(steps[at]);
  // The write side is the transport's own answer for this run, not a second computation of
  // it, and the read side is the Rust literal the updater is compiled from. A fourth `url`
  // ask would be the same address twice; a restated address here would drift.
  assert.equal(
    (step.match(/studio-update-channel\.sh url /g) ?? []).length,
    3,
    "the self-check resolves a channel address anywhere other than the three documents it probes",
  );
  assert.match(step, /client_latest="\$\(client_url Core\/crates\/serve\/src\/updater\/manifest\.rs\)" \|\| :/);
  assert.match(step, /client_index="\$\(client_url Core\/crates\/serve\/src\/updater\/index\.rs\)" \|\| :/);
  // The read side is found by shape — one `pub const <NAME>_URL` in the file it is
  // compiled from — so this workflow holds no copy of either address or of the identifiers
  // that name them, and the comparison cannot be satisfied by a constant nobody reads.
  assert.doesNotMatch(code(step), /CATALOG_URL|INDEX_URL/, "the self-check restates a client constant by name");
  assert.match(step, /\/pub const \[A-Z_\]\+_URL\//, "the client address is read by line position, not by declaration");
  assert.match(
    step,
    /substr\(\$0, RSTART \+ 1, RLENGTH - 2\)/,
    "the literal is taken with its quotes attached, so it can never equal an address",
  );
  // Ambiguity is a failure, not a choice: a source that declares two addresses, or none,
  // stops the release instead of having the job pick one.
  assert.match(step, /END \{ if \(found == 1 && url != ""\) print url; else exit 3 \}/);
  assert.match(step, /\[ -z "\$client_latest" \] \|\| \[ -z "\$client_index" \]/);
  assert.match(step, /::error::the updater sources no longer declare exactly one channel address each/);
  const mismatch = step.match(/::error::this job publishes to a channel the shipped client does not read[^\n]*/);
  assert.ok(mismatch, "the addresses are compared without naming what disagreed");
  // Both sides of both documents appear in the message: an error that says "addresses
  // differ" cannot be acted on from the log alone.
  for (const side of ["$latest", "$client_latest", "$index", "$client_index"]) {
    assert.ok(mismatch[0].includes(side), `the address mismatch does not name ${side}`);
  }
  // And it is a gate, not an annotation: the step exits on it, before it probes anything.
  const lines = commandLines([steps[at]])[0];
  const decided = lines.findIndex((line) => /^if \[ "\$client_latest" != "\$latest" \]/.test(line));
  const firstProbe = lines.findIndex((line) => /^if ! pull /.test(line));
  assert.ok(decided > -1 && firstProbe > decided, "the address assertion runs after the channel probes");
  assert.match(
    lines.slice(decided, decided + 3).join("\n"),
    /echo "::error::this job publishes[\s\S]*?exit 1/,
    "the address mismatch is printed without stopping the release",
  );
  // The step still holds no address of its own, which is what keeps this honest.
  assert.doesNotMatch(code(step), /raw\.githubusercontent|https?:\/\//);
});

test("the Studio release keeps the retired client's index unpublished", () => {
  const publish = job(workflow("release-studio-tauri"), "publish");
  // The retired name is probed at the channel's own public address, resolved by
  // the transport script rather than by a URL this file remembers.
  assert.match(publish, /legacy_index="\$\(bash scripts\/studio-update-channel\.sh url versions\.json\)"/);
  assert.match(publish, /curl -sL -o \/dev\/null -w '%\{http_code\}' "\$legacy_index"/);
  assert.match(publish, /::error::versions\.json must 404/);
  assert.match(publish, /if \[ "\$code" != "404" \]; then/);
  // Putting a document at the retired name is what lets an old client
  // auto-upgrade onto the new application identifier.
  assert.doesNotMatch(code(publish), /gh release[^\n]*(?<!studio-)versions\.json/);
  assert.doesNotMatch(code(publish), /studio-update-channel\.sh publish[^\n]*(?<!studio-)versions\.json/);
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
    // Both writers commit the channel documents, so both need the one permission
    // that lets a workflow move a branch, and neither may publish a release for it.
    assert.match(text, /contents: write/, name);
    assert.doesNotMatch(code(text), /studio-update-catalog/, name);
  }
});

test("the channel transport is the single place the branch is named", () => {
  const channel = readFileSync(new URL("../scripts/studio-update-channel.sh", import.meta.url), "utf8");
  assert.match(channel, /branch="\$\{CHANNEL_BRANCH:-studio-update\}"/);
  assert.match(channel, /raw\.githubusercontent\.com/);
  // Absent means 404 and nothing else: an API outage must not read as a first run
  // and rewind published history.
  assert.match(channel, /\*"Not Found"\*\)/);
  assert.match(channel, /sha: \$sha/);
  // The index writer defaults the same name, so the two scripts cannot split the
  // channel across two branches when a caller forgets to export the variable.
  const index = readFileSync(new URL("../scripts/studio-versions-index.sh", import.meta.url), "utf8");
  assert.match(index, /channel_branch="\$\{CHANNEL_BRANCH:-studio-update\}"/);
  // Neither workflow spells the raw address itself: every URL an installed client
  // would read comes back from `studio-update-channel.sh url`. And neither writes
  // the branch on its own — the transport is the only caller of the contents API, so
  // the optimistic-write token rule it encodes cannot be re-implemented inline.
  for (const name of ["release-studio-tauri", "withdraw-studio-version"]) {
    const body = code(workflow(name));
    assert.doesNotMatch(body, /raw\.githubusercontent/, `${name} builds a channel URL itself`);
    assert.doesNotMatch(body, /gh api|git push/, `${name} writes the channel outside the transport`);
  }
  // Each writer states the branch exactly once, in its env block, and refers to it
  // by the variable everywhere else. Two literals in one file is two places a
  // future edit can move, and a moved copy sends one writer to another branch.
  // The value is compared whole, so a renamed branch fails here instead of
  // matching the front of the string.
  for (const name of ["release-studio-tauri", "withdraw-studio-version"]) {
    const body = code(workflow(name));
    const pins = branchPins(body);
    assert.equal(pins.length, 1, `${name} sets CHANNEL_BRANCH ${pins.length} times`);
    assert.match(pins[0], /^\s*CHANNEL_BRANCH:\s*studio-update$/, `${name} pins a different channel branch: ${pins[0].trim()}`);
    const named = body.match(branchLiteral) ?? [];
    assert.equal(named.length, 1, `${name} spells the channel branch ${named.length} times in its code`);
  }
});

test("the withdraw workflow operates on the published index document", () => {
  const text = workflow("withdraw-studio-version");
  const step = job(text, "withdraw");
  assert.match(step, /bash scripts\/studio-versions-index\.sh withdraw "\$VERSION" "\$REASON"/);
  assert.match(step, /bash scripts\/studio-versions-index\.sh restore "\$VERSION"/);
  // It writes the same branch the release writes, named once and by the env block
  // the transport script reads. Anchored, so a branch renamed under it is a failure
  // here and not a prefix match that silently withdraws onto the old channel.
  assert.match(step, branchPin);
  assert.equal(branchPins(code(text)).length, 1, "the withdraw workflow pins the channel branch more than once");
  // The retired document name and GitHub's own latest slot are both wrong targets:
  // the index lives on the fixed channel branch the script resolves.
  assert.doesNotMatch(code(text), retiredIndex);
  assert.doesNotMatch(step, /--json tagName/);
});

test("the catalog scripts that hold those guarantees run on CI", () => {
  const ci = readFileSync(new URL("../.github/workflows/ci.yml", import.meta.url), "utf8");
  // A suite that exists but is named nowhere runs never: the transport and the index
  // it drives are both pinned here, and so is the gate this file audits.
  for (const file of [
    "ci-automation.test.mjs",
    "withdraw-version.test.mjs",
    "studio-versions-index.test.mjs",
    "studio-update-channel.test.mjs",
    "pr-author-gate.test.mjs",
  ]) {
    assert.ok(existsSync(new URL(`../scripts/${file}`, import.meta.url)), `scripts/${file} is not in the tree`);
    assert.ok(ci.includes(`scripts/${file}`), `ci.yml never runs scripts/${file}`);
  }
  // The other direction over the whole list, not just the five above: a suite renamed under
  // ci.yml fails the step with node's own "Could not find" instead of a sentence naming which
  // guard moved, which is how a renamed file turns into a deleted one.
  for (const named of runCommand(ci).flatMap((line) => line.split(/\s+/).filter((arg) => arg.endsWith(".test.mjs")))) {
    assert.ok(existsSync(new URL(`../${named}`, import.meta.url)), `ci.yml runs ${named}, which is not in the tree`);
  }
});

// A path-filtered trigger is the one part of a workflow nothing validates: an
// unlisted file means the workflow is simply not started, so the check it owns
// neither runs nor fails. `tests/dsh-plugin` pins the install address the
// onboarding docs publish, and that address lives in files the filter has to name
// — the regression it was written for is a docs-only pull request, which matched
// none of the original entries and ran nothing. These helpers read both sides out
// of the tree rather than restating them here, so a doc added to the guard's own
// list, or a guard file moved, is caught without editing this test.
const runCommand = (text) =>
  text
    .split(/\r?\n/)
    .filter((line) => /node --test/.test(line) && !/^\s*#/.test(line))
    .map((line) => line.trim());
// Which workflows actually invoke a suite, found by reading the run lines instead
// of trusting a name: the file that documents the check is not the file that runs
// it, and pinning the wrong one would leave the real trigger unpinned.
const workflowsRunning = (spec) =>
  readdirSync(new URL("../.github/workflows/", import.meta.url))
    .filter((entry) => entry.endsWith(".yml"))
    .map((entry) => entry.replace(/\.yml$/, ""))
    .filter((name) => runCommand(workflow(name)).some((line) => line.includes(spec)));
// The files a guard reads, taken from its own list literal.
const docsPinnedBy = (spec) => {
  const source = readFileSync(new URL(`../${spec}`, import.meta.url), "utf8");
  const m = source.match(/DOCS_CARRYING_MARKET_URL\s*=\s*\[([\s\S]*?)\]/);
  assert.ok(m, `${spec} declares no DOCS_CARRYING_MARKET_URL list to cross-check`);
  return [...m[1].matchAll(/["'`]([^"'`]+)["'`]/g)].map((entry) => entry[1]);
};
// The `pull_request` trigger's path filter, read the way the runner reads it: a block list
// under `paths:`, comment lines skipped. A filter is an allow-list, so a missing entry is a
// silent pass rather than a red check. No filter at all means the workflow runs on every pull
// request, which is returned as null.
const pullRequestPaths = (text) => {
  const lines = trigger(text, "pull_request").split(/\r?\n/);
  const filter = lines.findIndex((line) => /^ {4}paths(-ignore)?:\s*$/.test(line));
  if (filter < 0) return null;
  assert.ok(
    !/paths-ignore:/.test(lines[filter]),
    "the pull_request trigger filters with paths-ignore, which this pin cannot read",
  );
  const paths = [];
  for (const line of lines.slice(filter + 1)) {
    if (!line.trim() || /^\s*#/.test(line)) continue;
    const entry = line.match(/^ {6}-\s*(.+?)\s*$/);
    if (!entry) break;
    paths.push(scalar(entry[1]));
  }
  return paths;
};
const covered = (paths, file) =>
  paths === null ||
  paths.some((pattern) =>
    pattern.endsWith("/**") ? file.startsWith(pattern.slice(0, -3)) : pattern === file,
  );

test("the workflow running the market-address guard triggers on the docs it reads", () => {
  const spec = "tests/dsh-plugin/dsh-plugin.test.mjs";
  const runners = workflowsRunning(spec);
  // Exactly one runner: two workflows owning the same suite means two filters to
  // keep honest, and the narrower one can go quiet while the wider one still passes.
  assert.equal(
    runners.length,
    1,
    `${spec} is run by ${runners.length} workflows: ${runners.join(", ") || "none"}`,
  );
  const [name] = runners;
  const paths = pullRequestPaths(workflow(name));
  const docs = docsPinnedBy(spec);
  assert.ok(docs.length > 0, `${spec} pins no document`);
  for (const file of [spec, ...docs]) {
    assert.ok(
      covered(paths, file),
      `${name}.yml never triggers on ${file}, so a change to it runs no check`,
    );
  }
  // The other direction: an entry naming a file no longer in the tree makes the
  // filter a fiction — GitHub matches it against nothing and the workflow stays
  // quiet, which is how a renamed doc loses its guard while the pin still passes.
  for (const pattern of paths ?? []) {
    if (pattern.includes("*")) continue;
    assert.ok(
      existsSync(new URL(`../${pattern}`, import.meta.url)),
      `${name}.yml triggers on ${pattern}, which is not in the tree`,
    );
  }
});

// A grep that leaves at its first match closes the read end of the pipe, and the writer dies of
// SIGPIPE — which under `pipefail` arrives as the download's failure rather than as a satisfied
// search, i.e. a release stopped by a healthy artifact. The TUI release's self-check fixed it
// by writing the archive listing to a file and searching the file; nothing in any suite read
// that workflow, so the idiom could move back. Scoped to that one step on purpose: a probe of
// a short in-memory string cannot be killed by an early reader, and a file-wide ban would fire
// on the next unrelated `echo … | grep -q`.
test("a release self-check does not let a searching grep kill the command it reads", () => {
  const steps = stepsOf(job(workflow("release-tui"), "publish"));
  const at = steps.findIndex((step) => /^ {6}- name: Post-publish self-check/.test(step));
  assert.ok(at > -1, "the TUI release no longer runs a post-publish self-check");
  const lines = commandLines([steps[at]])[0];
  const searched = lines.filter((line) => /(^|\s)grep\s/.test(line));
  assert.ok(searched.length >= 2, `the self-check inspects ${searched.length} archive listings, expected one per format`);
  // The flags that stop a grep at its first match, in any bundle the step writes them in.
  const early = /(?:^|\s)-{1,2}[a-z-]*q[a-z-]*(?=\s|$)/;
  for (const line of lines) {
    const piped = line.split("|").slice(1).some((segment) => /^\s*grep\b/.test(segment) && early.test(segment));
    assert.ok(!piped, `an archive listing is searched through a pipe, which can kill its writer: ${line}`);
  }
});
