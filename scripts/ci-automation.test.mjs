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

test("the PR automation gates every job to the event types each behavior owns", () => {
  const text = workflow("pr-gate-and-labels");
  // `pull_request_target` is blocked by GitHub's default policy on public
  // repositories, which is why every run of it from run 319 (2026-12-02) on
  // produced zero jobs — the 318 runs before that date did run.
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
  assert.match(pinned, /^ +ref:\s*\$\{\{\s*github\.base_ref\s*\}\}/m);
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
    assert.doesNotMatch(step, /uses:/, "a step between the checkout and the gate can swap its tree");
    assert.doesNotMatch(step, /checkout|fetch|\bgit\b/, "the gate's tree must survive until it runs");
  }
});

test("no step anywhere in the PR automation reaches for a pull-request ref", () => {
  const text = workflow("pr-gate-and-labels");
  // Reading the event's head metadata is not the danger — that is how the jobs
  // stay same-repo only. What must never appear is a step that hands the runner
  // the contributor's tree: the raw pull ref, the head commit or branch, or a
  // clone deep enough to fetch either afterwards.
  for (const hay of [text, flattened(text)]) {
    assert.doesNotMatch(hay, /refs\s*\/\s*(pull|merge)/i);
    assert.doesNotMatch(hay, /head\s*[._]\s*(sha|ref|clone)/i);
    assert.doesNotMatch(hay, /fetch[\s_-]*depth/i);
  }
  // The retired event stays explainable in prose and untriggerable as a key.
  assert.doesNotMatch(text, /^\s*-?\s*pull_request_target\s*:/m);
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
// The channel branch, spelled as a branch and not as the prefix of a script or
// manifest name: `studio-update-channel.sh` and `studio-update-manifest.mjs`
// share the first words with it, so the lookahead keeps them out of the count.
const branchLiteral = /studio-update(?![-.\w])/g;
// Where a workflow states the branch it writes. Anchored at end of line on purpose:
// a loose match lets `CHANNEL_BRANCH: studio-update-beta` read as a correct pin, and
// a workflow pointed at a branch the client never reads is the whole failure mode.
const branchPins = (text) => text.match(/^ +CHANNEL_BRANCH: .*$/gm) ?? [];
const branchPin = /^\s+CHANNEL_BRANCH:\s*studio-update\s*$/m;
// Comment lines carry the prose that explains the channel; the addresses a run
// can actually execute are the ones that must not drift.
const code = (text) =>
  text
    .split(/\r?\n/)
    .filter((line) => !/^\s*#/.test(line))
    .join("\n");

test("the Studio release publishes the rollback index onto the channel branch", () => {
  const text = workflow("release-studio-tauri");
  const publish = job(text, "publish");
  assert.match(publish, /bash scripts\/studio-versions-index\.sh merge "\$VERSION" "\$TAG" "\$CANDIDATE"/);
  assert.match(publish, /studio-versions\.json/);
  // The merged body is validated before it is uploaded and again after it is read
  // back, so a channel that cannot serve what was written stops the release.
  assert.match(publish, /node scripts\/validate-studio-versions-index\.mjs/);
  // The catalog and the index share one address, so one script owns the transport
  // and the release pipeline never invents a second place to put a document.
  assert.match(publish, /bash scripts\/studio-update-channel\.sh publish dist latest\.json/);
  assert.match(publish, /bash scripts\/studio-update-channel\.sh url/);
  // A document channel is a branch and not a release: a release holding no
  // download and no note is what the maintainer deleted, so nothing here may
  // recreate one — neither by naming it nor by handing a catalog tag to `gh`.
  assert.doesNotMatch(text, /studio-update-catalog/);
  assert.doesNotMatch(publish, /CATALOG/);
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
   * Whether a probe asks an address the CDN cache key has never seen. The bust is
   * spelled either in the request itself or in the binding the request asks, because
   * the retired probe has to hand curl the transport's own variable — what must never
   * appear is an address that reaches curl untouched.
   */
  const busted = (line) =>
    /\?cb=/.test(line) ||
    [...line.matchAll(/\$(\w+)/g)].some((m) => new RegExp(`^\\s*${m[1]}="[^"]*\\?cb=`, "m").test(step));
  // One un-busted curl against a path written moments ago is the false red this pins
  // out: raw.githubusercontent is eventually consistent after a contents-API write, so
  // the release stops on a publish that succeeded.
  for (const line of probes) {
    assert.ok(busted(line), `single-shot unbusted channel probe: ${line.trim()}`);
    // Handing curl the live address itself is the same defect one line further out.
    assert.doesNotMatch(line, /"\$(?:latest|index)"/, `curl is given the bare channel address: ${line.trim()}`);
  }
  // The retired name keeps its own shape — a status code and no body, at the address
  // the transport printed — and is busted by rebinding that address, so the bust cannot
  // retarget the probe.
  assert.match(step, /legacy_index="\$legacy_base\?cb=\$\$-\$RANDOM-\$tried"/);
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
  const from = step.indexOf('legacy_index="$legacy_base?cb=');
  const decided = step.indexOf('if [ "$code" != "404" ]', from);
  assert.ok(from > -1 && decided > from, "the retired index is probed without a status decision");
  const legacy = step.slice(from, decided);
  assert.match(legacy, /\[ "\$code" = "404" \]/, "a stale cached 200 decides the retired-index check on one answer");
  assert.match(legacy, /sleep "\$lag"/, "the retired-index probe has no propagation allowance");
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
  assert.doesNotMatch(publish, /gh release[^\n]*(?<!studio-)versions\.json/);
  assert.doesNotMatch(publish, /studio-update-channel\.sh publish[^\n]*(?<!studio-)versions\.json/);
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
    assert.doesNotMatch(text, /studio-update-catalog/, name);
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
  assert.doesNotMatch(text, retiredIndex);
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
    assert.ok(ci.includes(`scripts/${file}`), `ci.yml never runs scripts/${file}`);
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
// The `pull_request` trigger's path filter, read the way the runner reads it: a
// block list under `paths:`, comment lines skipped. A filter is an allow-list, so
// a missing entry is a silent pass rather than a red check. No filter at all means
// the workflow runs on every pull request, which is returned as null.
const pullRequestPaths = (text) => {
  const lines = text.split(/\r?\n/);
  const at = lines.findIndex((line) => /^ {2}pull_request:\s*$/.test(line));
  assert.ok(at > -1, "the workflow never triggers on pull_request");
  // The event's own body ends at the next two-space key, so a sibling event's
  // filter cannot be mistaken for this one's.
  let filter = -1;
  for (let i = at + 1; i < lines.length; i += 1) {
    if (/^ {2}\S/.test(lines[i])) break;
    if (/^ {4}paths(-ignore)?:\s*$/.test(lines[i])) {
      filter = i;
      break;
    }
  }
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
    paths.push(entry[1].replace(/^["'](.*)["']$/, "$1"));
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
