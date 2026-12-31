import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { chmodSync, mkdirSync, readFileSync, readdirSync, existsSync, writeFileSync } from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { withTempRoot } from "./temp-root.mjs";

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

// The transport carries the rules a channel read needs: the retry allowance, the per-attempt
// cache-bust, and the wait that raw's advertised freshness actually requires. This step used to
// hold its own copy of all three, and the copy was the weaker one — a duplicated `${…:-6}` that
// a change to the transport would not reach, and a fixed five-second sleep measured against a
// lag of 236 to 248 seconds. So the pin is now in two halves: the step asks the transport and
// nothing else, and the transport is checked to actually do the retrying.
//
// How the step now asks. One read is `probe <name> <verb> <operands…>`, put in the background so
// the three share a single propagation window, and the helper's one call into the transport is
// the only place a channel address is read.
const PROBE_LAUNCH = /^probe ([a-z][\w-]*) (pull|absent) (.+)$/;
const TRANSPORT_CALL = /^bash scripts\/studio-update-channel\.sh "\$@"/;
/**
 * Split a shell line into the statements `;` and `&` separate, keeping the operator that ended
 * each. "Was this read backgrounded?" is a question about a control operator, so it is answered
 * from the operator and not from where the line happens to break; `&&` stays inside the
 * statement, because a read guarded by it still runs in the foreground. Quoted text is walked
 * through, since an address or a message may hold either separator.
 */
function statements(line) {
  const parts = [];
  let buf = "";
  let quote = "";
  for (let i = 0; i < line.length; i += 1) {
    const ch = line[i];
    if (quote) {
      buf += ch;
      if (ch === quote) quote = "";
      continue;
    }
    if (ch === '"' || ch === "'") quote = ch;
    else if (ch === "&" && line[i + 1] === "&") buf += ch;
    else if (ch === "&" || ch === ";") {
      parts.push({ text: buf.trim(), sep: ch });
      buf = "";
      continue;
    }
    buf += ch;
  }
  if (buf.trim() !== "") parts.push({ text: buf.trim(), sep: "" });
  return parts;
}
const testStep = (name, at) => {
  assert.ok(at > -1, `the publish job no longer runs ${name}`);
  return at;
};

/** The retry machinery `poll_public` runs, read out of the transport this job depends on. */
function transportProbe() {
  const channel = readFileSync(new URL("../scripts/studio-update-channel.sh", import.meta.url), "utf8");
  const body = channel.match(/poll_public\(\)\s*\{([\s\S]*?)\n\}/);
  assert.ok(body, "studio-update-channel.sh no longer defines poll_public()");
  return { text: channel, loop: body[1] };
}

/** The self-check step, and the channel reads its fan-out issued: name, verb, operands, and the
 *  line each sits on, plus every join the step waits on. All of it read off the code, comments
 *  stripped, so prose about a probe is never mistaken for one. */
function channelReads() {
  const publish = job(workflow("release-studio-tauri"), "publish");
  const steps = stepsOf(publish);
  const at = testStep("a post-publish catalog self-check",
    steps.findIndex((step) => /^ {6}- name: Post-publish catalog self-check/.test(step)));
  const step = code(steps[at]);
  const lines = step.split(/\r?\n/).map((line) => line.trim()).filter((line) => line !== "");
  const launches = [];
  const joins = [];
  lines.forEach((line, index) => {
    for (const part of statements(line)) {
      const found = part.text.match(PROBE_LAUNCH);
      if (found) {
        launches.push({
          name: found[1],
          verb: found[2],
          operands: found[3],
          text: part.text,
          background: part.sep === "&",
          index,
        });
      }
      if (/(^|[\s;|&])wait[\s"']/.test(part.text)) joins.push({ index, text: part.text });
    }
  });
  return { publish, step, lines, launches, joins };
}

/** The propagation knobs the transport ships, and the worst case one read of it can spend. */
function transportBudget() {
  const channel = readFileSync(new URL("../scripts/studio-update-channel.sh", import.meta.url), "utf8");
  const declared = (knob) => {
    const found = channel.match(new RegExp(`${knob}:-(\\d+)\\}`));
    assert.ok(found, `studio-update-channel.sh no longer defaults ${knob} in one assignment`);
    return Number(found[1]);
  };
  const bound = channel.match(/--max-time (\d+)/);
  assert.ok(bound, "studio-update-channel.sh bounds no single probe, so one hung socket is unbounded");
  const tries = declared("CHANNEL_VERIFY_TRIES");
  const floor = declared("CHANNEL_VERIFY_WAIT");
  const ceiling = declared("CHANNEL_VERIFY_MAX_WAIT");
  // The loop's own arithmetic, read from poll_public: the wall-clock allowance is the bound, and
  // the only thing that can push a read past it is the request already in flight when the
  // allowance runs out. The probe count is the backstop for a clock that does not move, so it
  // prices no window here — and it must stay large enough not to bind first, which is what
  // seconds < tries * (floor + probeBound) would say; the shipped 85 x 35 is far above 450.
  const seconds = ceiling + Number(bound[1]);
  assert.ok(
    tries * (floor + Number(bound[1])) > seconds,
    `studio-update-channel.sh stops a read after ${tries} probes, before its ${ceiling}s allowance is spent`,
  );
  return { tries, floor, ceiling, probeBound: Number(bound[1]), seconds };
}

test("the post-publish self-check holds no private copy of the channel read", () => {
  const { step, launches } = channelReads();
  // The defect class, named: a curl in this step is a second implementation of a rule the
  // transport owns, and it drifts the moment the transport's defaults move. None may come back.
  const own = step.split(/\r?\n/).filter((line) => /\bcurl\b/.test(line));
  assert.deepEqual(own, [], `the self-check probes the channel itself: ${own.map((l) => l.trim()).join(" | ")}`);
  assert.doesNotMatch(step, /CHANNEL_VERIFY_[A-Z_]*:-\d/, "the self-check defaults a propagation knob the transport also defaults");
  assert.doesNotMatch(step, /\bsleep\b/, "the self-check keeps its own wait between probes");
  // Three reads, and each of them is the transport's: the two documents and the retired name.
  assert.equal(launches.length, 3, `the self-check makes ${launches.length} channel reads, expected the two documents and the retired name`);
  assert.deepEqual(launches.map((read) => read.verb), ["pull", "pull", "absent"], "the three reads are not the catalog, the index and the retired name");
  const reads = launches.map((read) => read.text);
  assert.match(reads[0], /^probe latest pull "\$latest" "\$RUNNER_TEMP\/latest\.json" dist\/latest\.json$/);
  assert.match(reads[1], /^probe index pull "\$index" "\$RUNNER_TEMP\/studio-versions\.json" "\$RUNNER_TEMP\/published\/studio-versions\.json"$/);
  assert.match(reads[2], /^probe retired absent "\$legacy_index"$/);
  // The index read compares against the committed bytes, which this job captures in the same step
  // through the transport's own `fetch`: the merge script's copy of them lives in its private
  // scratch directory and is gone before the self-check runs.
  assert.match(step, /studio-update-channel\.sh fetch "\$RUNNER_TEMP\/published" studio-versions\.json/);
  // Handing the read the live address is what the transport's own url verb is for; a bare
  // address reaching a private curl was the same defect one line further out.
  for (const line of reads) {
    assert.match(line, /"\$(?:latest|index|legacy_index)"/, `a channel read resolves its own address: ${line}`);
  }
  // The fan-out has not become a second probe: exactly one line reaches the transport, inside the
  // helper, and it is reached with the verb and operands passed through rather than retyped.
  assert.equal(step.split(/\r?\n/).filter((line) => TRANSPORT_CALL.test(line.trim())).length, 1,
    "the step reaches the channel transport from more than one place");
  // …and the transport's loop is where the two guarantees the private copy held now live.
  const { loop } = transportProbe();
  assert.match(loop, /deadline=\$\(\(\ \$\(date \+%s\) \+ verify_max_wait \)\)/,
    "the channel read is bounded by a probe count instead of by the wall clock it allows itself");
  assert.match(loop, /\[ "\$left" -lt "\$verify_wait" \]; then break/, "nothing ends the read once the allowance is spent");
  assert.match(loop, /while :; do\s*\n\s*tried=\$\(\(tried \+ 1\)\)/, "the channel read asks the address once");
  assert.match(loop, /sleep "\$gap"/, "the channel read retries without waiting");
  assert.match(loop, /\[ "\$gap" -gt "\$left" \] && gap="\$left"/,
    "one wait can outlive the allowance the read is running on");
  // The bust is per attempt, and the key is the retry counter or the random: the same string
  // on every attempt would re-read the entry that served the lag. (It is not what defeats the
  // staleness — measured, raw keys on the path — but it is what keeps a never-fetched path
  // answering for itself, so it stays, and so does this pin.)
  assert.match(loop, /busted_url "\$base" "\$tried"/, "the probe does not carry a per-attempt query into the request");
  const busted = transportProbe().text.match(/busted_url\(\)\s*\{([\s\S]*?)\n\}/);
  assert.ok(busted, "studio-update-channel.sh no longer defines busted_url()");
  assert.match(busted[1], /\$\$.*\$RANDOM.*\$2|\\%s-\\%s-\\%s/, "the cache-bust is not a per-attempt value");
  assert.match(busted[1], /\?cb=/, "the probe carries no query string at all");
});

// The byte rule, which is the reason `pull` exists rather than the step calling `verify`: a
// non-empty body is not this release's document. A CDN error page is non-empty, and so is the
// copy cached before the write landed. The comparison moved into the transport with the probe,
// and the step still passes the published file to compare against.
test("the channel read compares the bytes it downloads, in the transport", () => {
  const publish = job(workflow("release-studio-tauri"), "publish");
  const steps = stepsOf(publish);
  const at = testStep("a post-publish catalog self-check",
    steps.findIndex((step) => /^ {6}- name: Post-publish catalog self-check/.test(step)));
  const step = code(steps[at]);
  const { text, loop } = transportProbe();
  // The expected file is an operand of the probe, so a caller cannot be taught to trust any
  // body again by simply leaving it out — the transport refuses a `pull` given three operands,
  // and refuses a serve probe whose comparison file holds no bytes. This job captures the
  // committed index through `fetch` in the same step precisely so the rule can be mandatory.
  assert.match(loop, /&&\s*cmp -s "\$dest" "\$expected"/,
    "a download is accepted on being non-empty instead of on matching the published bytes");
  assert.doesNotMatch(loop, /-z\s+"\$expected"/, "a probe drops its byte rule when the expected file is empty");
  assert.match(loop, /\[ "\$kind" = "serve" \] && \[ ! -s "\$expected" \]/,
    "a serve probe with nothing to compare against runs anyway");
  assert.match(loop, /\[\s*-\s*s\s+"\$dest"\s*\]/, "an empty body counts as a served document");
  // The two failures stay distinct: a probe that never answered is not a byte mismatch.
  assert.match(loop, /result=2/, "a probe that never answered can be reported as a byte mismatch");
  assert.match(loop, /if \[ "\$CHANNEL_LAST_STATUS" = "000" \]; then result=1; fi/);
  assert.match(text, /\|\| answer=""/, "a probe that cannot be made has no status to classify");
  assert.match(
    text,
    /case "\$CHANNEL_LAST_STATUS" in\n\s*'' \| \*\[!0-9\]\*\) CHANNEL_LAST_STATUS=000 ;;/,
    "a status that is not a number is used as if it were one",
  );
  // Nothing attests to an address that was not the one asked. Measured 2026-12-18: a channel
  // path never redirects, so refusing the hop costs no probe, while following one hands the
  // byte rule a body the guarded address never served.
  assert.match(text, /--proto '=https'/, "a channel probe can be answered over plaintext");
  assert.match(text, /--max-redirs 0/, "a channel probe can hop");
  assert.doesNotMatch(text, /curl [^\n]*(?:\s|^)-L/, "a channel probe asks for the hop in its own flags");
  assert.match(text, /curl [^\n]*%\{url_effective\}/, "the probe does not ask where the answer came from");
  assert.match(text, /\[ -n "\$CHANNEL_LAST_URL" \] && ! on_channel "\$CHANNEL_LAST_URL"/,
    "the address an answer arrived from is never guarded");
  // Absence means 404 and nothing else, and an address that never answered is not absence.
  assert.match(loop, /\[ "\$CHANNEL_LAST_STATUS" = "404" \]/, "a stale cached 200 decides the retired-index check on one answer");
  assert.match(text, /never answered, so its absence cannot be confirmed/);
  // The step still names what stopped it, and still hands the comparison file for the catalog.
  assert.match(step, /::error::\$CHANNEL_BRANCH does not serve the latest\.json this job published for \$TAG: \$\(cause_of "\$\(status_of latest\)"\)/);
  assert.match(step, /::error::\$CHANNEL_BRANCH does not serve the committed bytes of the rollback index: \$\(cause_of "\$\(status_of index\)"\)/);
  assert.match(step, /::error::versions\.json must 404/);
  const { launches } = channelReads();
  assert.equal(launches.length, 3, "the self-check does not probe the two documents and the retired name");
  assert.ok(launches[0].operands.includes("dist/latest.json"), "latest.json is not compared against the file this job published onto the channel");
  // Three operands on both pulls: the address, the destination, and the bytes the address has to
  // serve. The job's copy of the committed index is the `fetch` above, and the catalog's is the
  // artifact this job built. Counting operands is what keeps a fourth being added quietly, and
  // keeps a third from being dropped to get the old accept-anything read back.
  const operandCount = (read) => read.operands.split(/\s+/).filter((word) => word !== "").length;
  assert.equal(operandCount(launches[0]), 3, "the catalog read does not carry the address, the destination and the published file");
  assert.equal(operandCount(launches[1]), 3, "the rollback index read is not compared against the captured bytes");
});

// Waiting out the advertised freshness is what makes the read-back reliable, and it is slow:
// 302s measured against this repository's channel on 2026-12-18 with the shipped defaults. A
// step that asked its three reads one after another would therefore spend about fifteen minutes
// asleep inside a job that also signs and uploads, which is a release that times out on an
// ordinary day — a worse failure than the stale read this replaced. The three reads are aimed at
// three independent addresses, so they are issued together. These tests hold the two halves of
// that decision: the fan-out is real, its outcomes are still all collected, and the job's ceiling
// is derived from the transport rather than remembered.
test("the self-check's three channel reads share one propagation window", () => {
  const { launches, joins } = channelReads();
  assert.equal(launches.length, 3, "the self-check no longer makes the catalog, index and retired reads");
  // Structural: what makes a read concurrent is the `&` that ends it, not the line it sits on.
  for (const read of launches) {
    assert.ok(read.background, `channel read ${read.name} is issued in the foreground: ${read.text}`);
  }
  // …and one window, not three: nothing may be waited on before the last read is in flight, or
  // the reads queue again behind whichever join comes first, which is the same cost spelled so
  // that a diff still looks parallel.
  assert.ok(joins.length > 0, "the self-check issues background reads and never waits for any of them");
  const firstJoin = Math.min(...joins.map((join) => join.index));
  const lastLaunch = Math.max(...launches.map((read) => read.index));
  assert.ok(
    firstJoin > lastLaunch,
    `a channel read is queued behind a wait: the first join is on line ${firstJoin}, the last read issued on line ${lastLaunch}`,
  );
  // Still the transport's probe, so the parallelism has not smuggled a second implementation of
  // the cache behaviour back into the workflow.
  const { step } = channelReads();
  banPrivateRead(step);
});

// A private read is the defect this whole lane exists to catch: a curl, a sleep, or a propagation
// knob of the step's own is a copy of the transport's rules that goes stale when the transport
// moves. Asserted in both places so a rewrite that keeps the word `probe` and drops the routing
// cannot pass the concurrency test above.
function banPrivateRead(step) {
  assert.doesNotMatch(step, /\bcurl\b/, "the fan-out reads a channel address with a request of its own");
  assert.doesNotMatch(step, /\bsleep\b/, "the fan-out waits on its own clock instead of the transport's");
  assert.doesNotMatch(step, /CHANNEL_VERIFY_[A-Z_]*:-\d/, "the fan-out defaults a propagation knob the transport also defaults");
  assert.equal(step.split(/\r?\n/).filter((line) => TRANSPORT_CALL.test(line.trim())).length, 1,
    "the channel reads no longer all reach the transport through one call");
}

test("the self-check fails the release when one parallel channel read fails", () => {
  const { step, lines, launches, joins } = channelReads();
  const lastJoin = Math.max(...joins.map((join) => join.index));
  // Every read's outcome is collected after the join. An uncollected one would be a read whose
  // failure the step never sees, which turns a broken channel green.
  for (const read of launches) {
    const collected = lines.findIndex((line, i) => i > lastJoin && new RegExp(`status_of +${read.name}\\b`).test(line));
    assert.ok(collected > -1, `the ${read.name} read's outcome is never collected after the join`);
    const block = lines.slice(collected, collected + 4).join("\n");
    assert.match(lines[collected], /!= ?0/, `the ${read.name} outcome is judged by truthiness, not against success`);
    assert.match(block, /exit 1|failed=1/, `a failed ${read.name} read is named without stopping the step`);
  }
  // The verdict is on the recorded status, and a record that was never written must not read as
  // success: the collector's own fallback is what stands between a killed subshell and a green
  // release, so it is pinned three ways — the reader exists, it swallows nothing, and the value it
  // hands back for a missing record is not the one the checks compare against.
  const collector = step.match(/status_of\(\) \{([\s\S]*?)\n *\}/);
  assert.ok(collector, "the step collects probe outcomes without a named reader");
  assert.match(collector[1], /2>\/dev\/null/, "a missing status file makes the step's own read fail, not the check");
  assert.match(collector[1], /unread/, "a probe that never ran reads as success");
  // The names the step collects are the names it launched, so a fourth read cannot be added
  // without an outcome, and a dropped one cannot be collected from thin air.
  const collected = [...step.matchAll(/status_of +([a-z][\w-]*)/g)].map((m) => m[1]);
  assert.deepEqual([...new Set(collected)].sort(), launches.map((read) => read.name).sort(),
    "the outcomes collected are not the outcomes the fan-out recorded");
  // Both validators are reached only past the gate, so an absent body cannot be reported as the
  // shape problem it would otherwise be.
  const gate = step.split(/\r?\n/).findIndex((line) => /\$failed" != 0/.test(line) && /exit 1/.test(line));
  assert.ok(gate > -1, "the collected outcomes are never turned into one verdict");
  for (const validator of ["validate-studio-update-manifest", "validate-studio-versions-index"]) {
    const at = step.split(/\r?\n/).findIndex((line) => line.includes(validator));
    assert.ok(at > gate, `${validator} can run against a body whose read did not succeed`);
  }
});

// Everything above reads the step's text. That is how a step can pass them all and still lie: the
// fan-out's verdict travels through files, and a writer that records success unconditionally keeps
// every `status_of` pin intact while turning a failed probe green. So this runs the step. The
// commands are lifted out of the workflow itself, dropped into a workspace holding a channel
// transport whose exit codes are the scenario, and executed — which is the only way to ask what
// the step decides when a probe fails, when a probe is killed before it records, and when a record
// from an earlier execution of the same path is left standing in its place.
const FAKE_TRANSPORT = `#!/bin/bash
echo "$*" >> "$FAKE_CALLS"
case "\${1:-}" in
  url) printf 'https://channel.test/%s/%s/%s\\n' "$GITHUB_REPOSITORY" "$CHANNEL_BRANCH" "$2" ;;
  fetch) mkdir -p "$2" && printf '{"versions":[]}\\n' > "$2/studio-versions.json" ;;
  pull)
    case "$2" in
      *latest.json*) exit "\${FAKE_LATEST:-0}" ;;
      *)
        if [ -n "\${FAKE_DIE:-}" ]; then kill -9 "$PPID" 2>/dev/null; sleep 3; exit 1; fi
        exit "\${FAKE_INDEX:-0}" ;;
    esac ;;
  absent) exit "\${FAKE_RETIRED:-0}" ;;
  *) echo "unexpected verb: $*" >&2; exit 9 ;;
esac
`;

/**
 * The self-check step's own commands, executed. `overrides` are the fake transport's exit codes;
 * `mutate` rewrites the extracted shell, which is how the run proves it can tell a liar.
 */
function runSelfCheck({ mutate = null, stale = false, ...overrides } = {}) {
  return withTempRoot("channel-selfcheck-", (root) => runSelfCheckIn(root, { mutate, stale, ...overrides }));
}

function runSelfCheckIn(root, { mutate = null, stale = false, ...overrides } = {}) {
  const { step } = channelReads();
  const temp = path.join(root, "rt");
  for (const where of ["scripts", "dist", "bin", "Core/crates/serve/src/updater"]) {
    mkdirSync(path.join(root, where), { recursive: true });
  }
  mkdirSync(temp, { recursive: true });
  // A record left behind by an earlier execution of this same path: fan2's second case, which is
  // the one a pre-launch clear exists for, and the one a fresh temporary directory cannot show.
  if (stale) writeFileSync(path.join(temp, "probe-index.status"), "0\n");
  const write = (name, text, executable = false) => {
    const where = path.join(root, name);
    writeFileSync(where, text);
    if (executable) chmodSync(where, 0o755);
  };
  write("scripts/studio-update-channel.sh", FAKE_TRANSPORT, true);
  // The step refuses to run unless the addresses it publishes to are the addresses the shipped
  // client reads, so the workspace holds the two constants it lifts them out of.
  write("Core/crates/serve/src/updater/manifest.rs",
    'pub const LATEST_URL: &str = "https://channel.test/1012905/DeepSeek-Reasonix-rs/studio-update/latest.json";\n');
  write("Core/crates/serve/src/updater/index.rs",
    'pub const ROLLBACK_URL: &str = "https://channel.test/1012905/DeepSeek-Reasonix-rs/studio-update/studio-versions.json";\n');
  write("dist/latest.json", '{"version":"2.40.0"}\n');
  write("bin/node", '#!/bin/sh\necho "node $*" >> "$NODE_CALLS"\nexit 0\n', true);
  // The step block carries its YAML scaffolding; only the shell after `set -euo pipefail` is
  // what the runner executes, and only at its own indentation.
  const raw = step.split(/\r?\n/);
  const head = raw.findIndex((line) => /^ *set -euo pipefail *$/.test(line));
  assert.ok(head > -1, "the self-check step no longer opens with `set -euo pipefail`, so its shell cannot be lifted out");
  const indent = raw[head].match(/^ */)[0].length;
  const extracted = raw.slice(head).map((line) => line.slice(indent)).join("\n");
  // `mutate` is how the run proves it could tell: an unrecognised line is a mutation that silently
  // did not happen, and every assertion built on it would then be vacuous.
  const body = mutate === null ? extracted : mutate(extracted);
  if (mutate !== null) assert.notEqual(body, extracted, "the mutation this run is built to prove was detected did not apply");
  write("self-check.sh", body);
  const calls = path.join(root, "calls");
  const nodeCalls = path.join(root, "node-calls");
  writeFileSync(calls, "");
  writeFileSync(nodeCalls, "");
  // Forward slashes, because the script this hands to bash runs under MSYS on Windows and a
  // backslash there is a quote character rather than a separator.
  const posix = (where) => where.split(path.sep).join("/");
  const run = spawnSync("bash", [posix(path.join(root, "self-check.sh"))], {
    encoding: "utf8",
    cwd: root,
    env: {
      ...process.env,
      PATH: `${path.join(root, "bin")}:${process.env.PATH}`,
      RUNNER_TEMP: posix(temp),
      GITHUB_REPOSITORY: "1012905/DeepSeek-Reasonix-rs",
      CHANNEL_BRANCH: "studio-update",
      TAG: "studio-v2.40.0",
      VERSION: "v2.40.0",
      FAKE_CALLS: calls,
      NODE_CALLS: nodeCalls,
      ...overrides,
    },
    timeout: 60000,
  });
  return {
    status: run.status,
    out: `${run.stdout ?? ""}${run.stderr ?? ""}`,
    // The records the step's verdict is built from, and nothing else in its temp directory.
    records: readdirSync(temp).filter((name) => name.startsWith("probe-")).sort()
      .map((name) => `${name}=${readFileSync(path.join(temp, name), "utf8").trim()}`),
    validated: readFileSync(nodeCalls, "utf8").split(/\r?\n/).filter((line) => line !== "").length,
  };
}

test("the self-check's probe fan-out is executed, and a writer cannot report a green it did not earn", () => {
  // The baseline: three probes that succeed leave three zero records, run both validators, and
  // print the sentence the release log is read for.
  const green = runSelfCheck();
  assert.equal(green.status, 0, `a healthy channel did not pass the self-check: ${green.out}`);
  assert.match(green.out, /self-check ok:/, "the passing run prints nothing an operator can read");
  assert.equal(green.validated, 2, "the validators were not both reached on a healthy channel");
  assert.deepEqual(
    green.records,
    ["probe-index.status=0", "probe-latest.status=0", "probe-retired.status=0"],
    "the fan-out did not record one verdict per probe",
  );

  // The load-bearing case: a probe that exits non-zero stops the release, and stops it at the
  // gate rather than in a validator handed a body that never arrived.
  const failed = runSelfCheck({ FAKE_INDEX: "1" });
  assert.notEqual(failed.status, 0, `a rollback index whose probe failed was reported green: ${failed.out}`);
  assert.match(failed.out, /does not serve the committed bytes of the rollback index/,
    "the failing read was not named as the rollback index");
  assert.equal(failed.validated, 0, "a probe that failed still handed its body to the validators");

  // A probe killed before it records leaves the marker standing, and a record left behind by an
  // earlier execution of the same path is not this run's verdict either: both halves of fan2, run
  // against the step's own shell.
  const killed = runSelfCheck({ FAKE_DIE: "1" });
  assert.notEqual(killed.status, 0, `an index probe that never recorded was reported green: ${killed.out}`);
  assert.match(killed.out, /does not serve the committed bytes of the rollback index/,
    "a probe that recorded nothing is not named as a failed one");
  // The marker has to still be standing: a probe that died and one that recorded are different
  // hazards, and only the first is answered by the pending-then-rename write.
  assert.ok(killed.records.includes("probe-index.status=unread"),
    `the killed probe's record was written after all, so this run never reproduced the hazard: ${killed.records.join(", ")}`);
  const staleGreen = runSelfCheck({ FAKE_DIE: "1", stale: true });
  assert.notEqual(staleGreen.status, 0,
    `a green left by an earlier execution was read as this run's verdict: ${staleGreen.out}`);

  // …and the two pins that make the above non-vacuous: a writer that records success whatever the
  // probe said, and a step that never clears the previous run's records.
  const liar = runSelfCheck({
    FAKE_INDEX: "1",
    mutate: (text) => text.replace(
      /printf '%s\\n' "\$status" >"\$RUNNER_TEMP\/probe-\$name\.pending"/,
      "printf '0\\n' >\"$RUNNER_TEMP/probe-$name.pending\"",
    ),
  });
  assert.equal(liar.status, 0,
    "this suite's own harness failed to make a writer that lies about its probe go green, so the assertion below proves nothing");
  const leftover = runSelfCheck({
    FAKE_DIE: "1",
    stale: true,
    // The step clears the previous run's records twice over: it removes them, and it writes an
    // The step clears the previous run's records twice over: it removes them, and it writes an
    // explicit unread marker into each slot. Take both and a stale green is a verdict again.
    mutate: (text) => text
      .replace(/[ ]*rm -f "\$RUNNER_TEMP"\/probe-\*\.status[^\n]*\n/, "")
      .replace(/printf 'unread\\n' >"\$RUNNER_TEMP\/probe-\$name\.status"/, ": # unmarked"),
  });
  assert.equal(leftover.status, 0,
    "the pre-launch clear is not what keeps a stale green record from being read as this run's verdict — without it the step goes green on somebody else's verdict");
});

// A status value is one observation, not two diagnoses. Each probe below runs through the step's
// own shell, so what is asserted is the sentence the shell prints for the code the transport
// recorded — the only way to catch a mapping that names the wrong cause while the YAML and the
// wording around it stay in place.
test("the self-check prints the cause its recorded code supports, then the operator's next command", () => {
  // The case the shipped sentence got backwards: an edge that served the retired document at
  // length was reported as a transport that refused to ask for it.
  const served = runSelfCheck({ FAKE_RETIRED: "2" });
  assert.equal(served.status, 1, `a retired name answered with a body ended the step ${served.status}, not 1: ${served.out}`);
  assert.match(served.out, /versions\.json must 404 on studio-update: the address answered, and with other bytes/,
    "a retired name served with a body is not reported as what it was served with");
  assert.doesNotMatch(served.out, /refused the address|never answered/,
    `the body-served case is still blamed on the transport: ${served.out}`);
  // …and its opposite, which that one sentence used to cover for both.
  const unreachable = runSelfCheck({ FAKE_RETIRED: "1" });
  assert.match(unreachable.out, /versions\.json must 404 on studio-update: the address never answered the transport/,
    "an address that never answered is not reported as one that answered");
  assert.doesNotMatch(unreachable.out, /with other bytes/, "the unreachable case claims a body it never saw");
  // The two pulls read the same code the same way, and a killed probe is a third cause.
  assert.match(runSelfCheck({ FAKE_LATEST: "2" }).out,
    /does not serve the latest\.json this job published for studio-v2\.40\.0: the address answered, and with other bytes/,
    "the catalog read reports a failure without saying what the address did");
  assert.match(runSelfCheck({ FAKE_INDEX: "1" }).out,
    /does not serve the committed bytes of the rollback index: the address never answered the transport/,
    "the rollback index read reports a failure without saying what the address did");
  assert.match(runSelfCheck({ FAKE_DIE: "1" }).out,
    /does not serve the committed bytes of the rollback index: the probe was killed before it recorded/,
    "a probe that recorded nothing is reported as one that answered");
  // Non-vacuity: collapse the two arms the way the shipped step used to and the sentence printed
  // above stops being printable. If this run were green, the pins would be reading YAML, not shell.
  const collapsed = runSelfCheck({
    FAKE_RETIRED: "2",
    mutate: (text) => text.replace(
      /2\) echo "the address answered, and with other bytes[^"]*"/,
      "2) echo \"the address never answered the transport's probes\"",
    ),
  });
  assert.doesNotMatch(collapsed.out, /versions\.json must 404 on studio-update: the address answered/,
    "this run's mutation did not re-create the conflation, so the pins above prove nothing");
  assert.match(collapsed.out, /versions\.json must 404 on studio-update: the address never answered/,
    "the mutated step did not print the wrong cause, so this harness is not executing the case arms");

  // The step is the job's last one and the channel is already written, so a red has to carry the
  // next command rather than only the verdict — and say what that command is not.
  const failed = runSelfCheck({ FAKE_INDEX: "2" });
  for (const [pattern, name] of [
    [/studio-update-channel\.sh exists/, "the branch probe"],
    [/studio-update-channel\.sh verify latest\.json dist\/latest\.json/, "the catalog re-verify"],
    [/studio-update-channel\.sh verify studio-versions\.json \S*published\/studio-versions\.json/, "the index re-verify"],
    [/studio-update-channel\.sh absent \S+versions\.json/, "the retired-name re-probe"],
    [/gh workflow run withdraw-studio-version\.yml .*-f version=2\.40\.0/, "the withdraw for this version"],
  ]) assert.match(failed.out, pattern, `a red self-check does not print ${name}`);
  assert.match(failed.out, /GITHUB_REPOSITORY=1012905\/DeepSeek-Reasonix-rs CHANNEL_BRANCH=studio-update bash scripts\/studio-update-channel\.sh exists/,
    "the printed re-verify does not carry this run's coordinates, so it cannot be pasted and run");
  assert.match(failed.out, /republishes the same bytes|rolls nothing back/,
    "the remediation leaves a rerun looking like a rollback");
  assert.doesNotMatch(runSelfCheck().out, /withdraw-studio-version\.yml/,
    "a green self-check prints a withdraw command no operator asked for");
});

test("the publish job's ceiling covers the propagation window the transport can make it wait", () => {
  const budget = transportBudget();
  const publish = job(workflow("release-studio-tauri"), "publish");
  const ceiling = Number(scalarOf(publish, "timeout-minutes"));
  assert.ok(Number.isInteger(ceiling) && ceiling > 0, "the publish job declares no usable timeout-minutes");
  // The job waits out a window per sequential channel read: the catalog's read-back, the rollback
  // index's own verify inside the merge script, and one shared window for the self-check's fan-out.
  const indexScript = readFileSync(new URL("../scripts/studio-versions-index.sh", import.meta.url), "utf8");
  const windows = (code(publish).match(/studio-update-channel\.sh verify /g) ?? []).length
    + (code(indexScript).match(/channel_script" verify /g) ?? []).length
    + 1;
  const waiting = windows * budget.seconds;
  assert.ok(
    ceiling * 60 >= waiting,
    `timeout-minutes ${ceiling} is ${ceiling * 60}s, under the ${waiting}s the ${windows} channel windows can take ` +
    `at the shipped budget (a ${budget.ceiling}s allowance per read, every probe bounded at ` +
    `${budget.probeBound}s, the ${budget.floor}s floor between them, and ${budget.tries} probes as the backstop)`,
  );
  // The wait is this job's cost and nobody else's: the other two never read a channel address, so
  // raising their ceilings would only hide a real hang wherever it happened.
  const text = workflow("release-studio-tauri");
  const jobs = [...text.slice(text.search(/^jobs:$/m)).matchAll(/^ {2}([a-z][\w-]*):$/gm)].map((m) => m[1]);
  const others = Object.fromEntries(
    jobs.filter((id) => id !== "publish").map((id) => [id, Number(scalarOf(job(text, id), "timeout-minutes"))]),
  );
  assert.deepEqual(others, { resolve: 10, build: 60 }, "a job that reads no channel document moved its ceiling for this wait");
});

// Every job that can make the transport wait, and what one execution of it can spend. The release
// job was budgeted first above; the operator-facing path that reaches the same read was left at the
// ceiling it had when a probe slept five seconds. The same arithmetic binds both, and here it
// matters more, not less: a withdrawal that dies inside its own ceiling leaves the bad release
// listed as installable, which is the one outcome that workflow exists to prevent.
//
// Nothing here is remembered from the workflows. The windows are recomputed from the transport's
// shipped knobs every run, the call sites the table states are re-read from the job's own code, and
// the set of reaching jobs is discovered across `.github/workflows/`, so a new caller of the
// channel read has to be budgeted before it can merge.
//
//   `polls`    the job's own literal `studio-update-channel.sh verify|pull|absent` call sites.
//   `index`    the index cycles one run can reach. Each carries `publish_next`'s read-back, and
//              how many that is comes out of studio-versions-index.sh below, not out of here.
//   `fan`      one propagation window for a fan-out issued through the transport helper: the whole
//              point of backgrounding those reads is that they share a window, and the test above
//              is what proves they are still backgrounded and still joined after the last launch.
//   `headroom` the job's non-waiting work. Release: the 60 the ceiling carries over the three
//              windows, against the 64s of non-waiting steps the same job measured end to end in
//              run 50243627193 and the shipped verifier's ~7 min cold build beside them. The
//              Withdraw entry prices 22s of equivalent steps there — setup and checkout 15s,
//              the catalog write 2s, the index cycle 2s, the self-check 1s, the notes render 2s —
//              taken at the same ~7.5x margin, which also covers the 18 `gh` round trips the worst
//              run can make at 5s apiece (measured ~0.5s against this API) and the write retry's
//              two 5s sleeps.
//   `ceiling`  the shipped `timeout-minutes`, pinned whole so a quiet trim goes red. Neither is
//              the bare sum: a job that dies inside its own ceiling mid-withdrawal leaves the bad
//              release listed as installable, and a job that dies between the channel write and
//              its read-back leaves a published document nobody attested to, so both carry at
//              least a quarter of the priced work again on top. The withdraw's 25 minutes are
//              615s of priced work carried at 2.4x, and the extra is deliberate: the resume path
//              it prints on failure re-runs the whole read-back, and an operator runs it by hand.
const CHANNEL_WAITERS = [
  {
    workflow: "release-studio-tauri", job: "publish",
    polls: 1, indexSites: 1, index: 1, fan: 1,
    headroom: 480, ceiling: 60,
  },
  {
    workflow: "withdraw-studio-version", job: "withdraw",
    polls: 0, indexSites: 2, index: 1, fan: 0,
    headroom: 165, ceiling: 25,
  },
];

const jobIds = (text) =>
  [...text.slice(text.search(/^jobs:$/m)).matchAll(/^ {2}([a-z][\w-]*):$/gm)].map((m) => m[1]);
const workflowNames = () =>
  readdirSync(new URL("../.github/workflows/", import.meta.url))
    .filter((entry) => entry.endsWith(".yml"))
    .map((entry) => entry.replace(/\.yml$/, ""));
// Which channel reads a job's code can make, counted on the lines the runner executes: a remark
// that quotes `studio-update-channel.sh verify` buys no window for anybody.
const channelCallSites = (body) => ({
  polls: (body.match(/studio-update-channel\.sh (verify|pull|absent) /g) ?? []).length,
  fan: (body.match(/studio-update-channel\.sh "\$@"/g) ?? []).length,
  indexSites: (body.match(/studio-versions-index\.sh (merge|withdraw|restore) /g) ?? []).length,
});
const channelReachingJobs = () => {
  const found = [];
  for (const name of workflowNames()) {
    const text = workflow(name);
    for (const id of jobIds(text)) {
      const sites = channelCallSites(code(job(text, id)));
      if (sites.polls + sites.fan + sites.indexSites > 0) found.push({ name, id, sites });
    }
  }
  return found;
};

test("every job that reaches the channel read is covered by the transport's worst case", () => {
  const budget = transportBudget();
  const indexScript = readFileSync(new URL("../scripts/studio-versions-index.sh", import.meta.url), "utf8");
  // The index cycle the release and the withdrawal both drive: one public read-back per run.
  const indexWindows = (code(indexScript).match(/channel_script" verify /g) ?? []).length;
  assert.equal(indexWindows, 1, "an index cycle no longer reads the public address back exactly once");

  const reached = channelReachingJobs();
  assert.deepEqual(
    reached.map((read) => `${read.name}#${read.id}`).sort(),
    CHANNEL_WAITERS.map((entry) => `${entry.workflow}#${entry.job}`).sort(),
    "the jobs that can reach the channel read are not the jobs budgeted in CHANNEL_WAITERS",
  );
  const problems = [];
  for (const entry of CHANNEL_WAITERS) {
    const found = reached.find((read) => read.name === entry.workflow && read.id === entry.job);
    if (!found) {
      problems.push(`${entry.workflow}#${entry.job} no longer reaches the channel read at all`);
      continue;
    }
    const wanted = JSON.stringify({ polls: entry.polls, fan: entry.fan, indexSites: entry.indexSites });
    if (JSON.stringify(found.sites) !== wanted) {
      problems.push(`${entry.workflow}#${entry.job} changed the channel reads it issues without its budget moving: ` +
        `${JSON.stringify(found.sites)} against the pinned ${wanted}`);
      continue;
    }
    const text = workflow(entry.workflow);
    const ceiling = Number(scalarOf(job(text, entry.job), "timeout-minutes"));
    if (!Number.isInteger(ceiling) || ceiling <= 0) {
      problems.push(`${entry.workflow}#${entry.job} declares no usable timeout-minutes`);
      continue;
    }
    const windows = entry.polls + entry.index * indexWindows + entry.fan;
    const waiting = windows * budget.seconds;
    if (ceiling * 60 < waiting) {
      problems.push(`${entry.workflow}#${entry.job}: timeout-minutes ${ceiling} is ${ceiling * 60}s, under the ${waiting}s ` +
        `the ${windows} channel windows can take at the shipped budget (a ${budget.ceiling}s allowance per read, ` +
        `every probe bounded at ${budget.probeBound}s, and ${budget.tries} probes as the backstop)`);
    }
    const priced = (waiting + entry.headroom) * 5;
    if (ceiling * 60 * 4 < priced) {
      problems.push(`${entry.workflow}#${entry.job}: ${ceiling * 60}s covers the ${waiting}s of channel windows and the ` +
        `${entry.headroom}s priced beside it in CHANNEL_WAITERS, but leaves under a quarter of that again for what ` +
        `neither number models — it needs ${Math.ceil(priced / 4)}s, ${Math.ceil(priced / 4) - ceiling * 60}s more`);
    }
    if (ceiling !== entry.ceiling) {
      problems.push(`${entry.workflow}#${entry.job} moved its ceiling without this pin moving: ${ceiling} against ${entry.ceiling}`);
    }
  }
  assert.deepEqual(problems, [], `the channel propagation budgets did not hold, all ${problems.length} of them: ${problems.join(" | ")}`);
});

// The table counts the withdraw job's index cycles as one although the file holds two writers, and
// that is only honest because a run takes a single branch: the ceiling has to cover whichever arm
// it chose, and it may not be sized for a run that does both, which cannot happen. Read off the
// step's own structure — one `if` on the input, the two writers either side of its `else` — and the
// heavier arm is named, because the round trips priced above belong to it.
test("a withdraw run reaches one index writer, and its ceiling covers that arm", () => {
  const steps = stepsOf(job(workflow("withdraw-studio-version"), "withdraw"));
  const at = steps.findIndex((step) => /studio-versions-index\.sh (withdraw|restore) /.test(code(step)));
  assert.ok(at > -1, "the withdraw job writes the rollback index nowhere");
  const lines = commandLines([steps[at]])[0];
  const writers = lines
    .map((line, index) => ({ line, index }))
    .filter(({ line }) => /studio-versions-index\.sh (withdraw|restore) /.test(line));
  assert.equal(writers.length, 2, `the step holds ${writers.length} index writers, expected the withdraw and restore arms`);
  const guard = lines.findIndex((line) => /^if \[ "\$RESTORE" = "true" \]; then$/.test(line));
  const split = lines.findIndex((line, index) => index > guard && /^else$/.test(line));
  assert.ok(
    guard > -1 && split > guard,
    "the two index writers are not the branches of one if on the restore input, so a run can reach both",
  );
  const taken = writers.filter(({ index }) => index > guard);
  assert.equal(taken.length, 2, "an index writer sits outside the branch that chooses it");
  const before = taken.filter(({ index }) => index < split);
  const after = taken.filter(({ index }) => index > split);
  assert.deepEqual(
    [before.length, after.length],
    [1, 1],
    "the two index writers are not one to a side of the else, so a single run can reach both windows",
  );
  assert.match(before[0].line, /studio-versions-index\.sh restore /, "restore is no longer the arm the input selects");
  assert.match(after[0].line, /studio-versions-index\.sh withdraw /, "withdraw is no longer the else arm");
  // The arm the budget is sized for: withdrawing also demotes the release before the catalog moves.
  const demote = lines.findIndex((line) => /^if ! gh release edit "studio-v\$\{VERSION\}"/.test(line));
  assert.ok(demote > split, "the release demote is no longer inside the withdraw arm this budget counts");
  // The failure this ceiling exists to avoid is a half-applied withdrawal: demoted, still listed as
  // installable. Both arms therefore print the commands that finish the job, taken after the write
  // they resume, and a run that stops reports it rather than exiting on the tool's own message.
  const resumed = lines.filter((line) => /^echo "resume with: bash /.test(line));
  assert.equal(resumed.length, 2, `the step prints ${resumed.length} resume commands, expected one per arm`);
  assert.match(resumed[0], /\$index_tool restore \$VERSION/, "the restore arm's resume line is not the command that restores");
  assert.match(resumed[1], /\$index_tool withdraw \$VERSION /, "the withdraw arm's resume line is not the command that withdraws");
  assert.ok(
    lines.filter((line) => /^echo "re-verify: bash /.test(line)).length === 1
    && lines.filter((line) => /node scripts\/validate-studio-versions-index\.mjs /.test(line)).length === 1,
    "the resume output never says how to re-read the channel it just wrote",
  );
  const failure = lines.filter((line) => /::error::.*(did not reach|still offered as installable)/.test(line));
  assert.equal(failure.length, 2, "an arm can fail without naming the state the channel is left in");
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
  const firstProbe = lines.findIndex((line) => PROBE_LAUNCH.test(line.trim()));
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
  // The probe is the transport's own. What is pinned here is that the retired name is asked at
  // the address the transport printed, through the verb that proves absence, and that no curl
  // of the job's own survives to drift away from the transport's cache behaviour.
  assert.match(publish, /probe retired absent "\$legacy_index"/);
  assert.doesNotMatch(code(publish), /\bcurl\b/, "the release job probes the channel with a curl of its own again");
  assert.match(publish, /::error::versions\.json must 404/);
  // …and the rule it enforces lives where the read does: a 404 is absence, anything else is not.
  const probe = readFileSync(new URL("../scripts/studio-update-channel.sh", import.meta.url), "utf8");
  assert.match(probe, /\[ "\$CHANNEL_LAST_STATUS" = "404" \]/, "absence is no longer decided by the status alone");
  assert.match(probe, /answers HTTP \$CHANNEL_LAST_STATUS where only a 404 is acceptable/);
  assert.match(probe, /never answered, so its absence cannot be confirmed/);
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

// The leg names each suite by hand, so a file created after the list was written sits outside
// every pull-request gate — which is how eight tracked suites came to sit outside it. Totality
// plus named exceptions is the fix; a glob would pull in suites needing a compiler.
const SCRIPT_LEG_EXEMPT = [];
// Ratchet: an exemption is debt, and the array holds none. An entry must state a property of the
// suite — tracked, present on disk, run by no leg — and fit a ceiling that only shrinks.
const SCRIPT_LEG_EXEMPT_CEILING = 0;

test("every tracked scripts suite is run by a CI leg or recorded as an exception", () => {
  const ci = workflow("ci");
  const suites = tracked("scripts").filter((file) => file.endsWith(".test.mjs")).sort();
  // A universe that came back empty would make every assertion below true of nothing.
  assert.ok(suites.length > 25, `git ls-files named ${suites.length} scripts suites: the universe was read wrong`);
  const named = new Set(
    runCommand(ci).flatMap((line) => line.split(/\s+/).filter((arg) => arg.endsWith(".test.mjs"))),
  );
  assert.ok(named.size > 20, `ci.yml names ${named.size} suites: the step list was not parsed`);
  const exempt = new Set();
  for (const { file, reason } of SCRIPT_LEG_EXEMPT) {
    assert.ok(reason.length >= 80, `${file} is exempted without a reason naming a property of the suite`);
    assert.ok(!exempt.has(file), `${file} appears twice in the exception array`);
    exempt.add(file);
    // A stale exemption reads as coverage the leg does not have, so it reddens: tracked, on
    // disk, and still not run by any leg.
    assert.ok(suites.includes(file), `${file} is exempted but no longer tracked`);
    assert.ok(existsSync(new URL(`../${file}`, import.meta.url)), `${file} is exempted but not in the tree`);
    assert.ok(!named.has(file), `${file} is exempted and also run by ci.yml: delete the exemption`);
  }
  assert.ok(
    exempt.size <= SCRIPT_LEG_EXEMPT_CEILING,
    `the exception array holds ${exempt.size} suites over a ceiling of ${SCRIPT_LEG_EXEMPT_CEILING}: wire it instead`,
  );
  const missing = suites.filter((file) => !named.has(file) && !exempt.has(file));
  assert.deepEqual(missing, [], "tracked suites run by no CI leg and named by no exception");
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

// The `changes` job decides what a pull request proves, and it decides it in shell: a
// `grep -qvE` and a `case` loop that no YAML schema can read. Pinning those words would
// prove the file still contains them and nothing about what they classify, so this runs
// the step. The block is lifted verbatim out of the workflow, the three `${{ }}` event
// expressions are replaced by the variables the runner would have substituted, and `git`
// is answered by a stub that reports exactly the file list the scenario names. That is how
// to answer "does a pull request touching only workers/remote/src/pairing.ts cause the
// worker suite to run" without waiting for one.
const ZERO_SHA = "0".repeat(40);
const repoRoot = fileURLToPath(new URL("../", import.meta.url));
const posixPath = (where) => where.split(path.sep).join("/");
const probe = (args, cwd) => {
  const run = spawnSync("git", args, { cwd, encoding: "utf8" });
  assert.equal(run.status, 0, `git ${args.join(" ")} failed: ${run.stderr ?? ""}`);
  return run.stdout;
};
/** A `run: |` block, dedented to what the runner actually executes. Blank lines go; the
 *  block's own indentation is measured rather than assumed, so reflowing the YAML costs
 *  nothing and a step that lost its literal block scalar fails loudly here. */
function runBody(step, name) {
  const raw = step.split(/\r?\n/);
  const at = raw.findIndex((line) => /^ *run: \|[ \t]*$/.test(line));
  assert.ok(at > -1, `${name} has no \`run: |\` block to lift`);
  const lines = raw.slice(at + 1).filter((line) => line.trim() !== "");
  assert.ok(lines.length > 0, `${name} runs nothing`);
  const indent = Math.min(...lines.map((line) => line.match(/^ */)[0].length));
  return `${lines.map((line) => line.slice(indent)).join("\n")}\n`;
}
const EVENT_MARKERS = [
  ["${{ github.event_name }}", '"$CI_EVENT"'],
  ["${{ github.event.pull_request.base.sha }}", '"$CI_BASE"'],
  ["${{ github.event.before }}", '"$CI_BEFORE"'],
];
/** Runs the real classifier over `files` and returns its `GITHUB_OUTPUT` pairs. */
function classify(files, { mutate = null, event = "pull_request" } = {}) {
  const step = stepsOf(job(workflow("ci"), "changes")).find((body) => /code=true/.test(body));
  assert.ok(step, "the changes job no longer holds a filter step that defaults `code`");
  let shell = runBody(step, "the changes filter step");
  for (const [from, to] of EVENT_MARKERS) {
    assert.ok(shell.includes(from), `the filter step no longer reads ${from}, so this harness cannot run it`);
    shell = shell.split(from).join(to);
  }
  if (mutate !== null) {
    const next = mutate(shell);
    assert.notEqual(next, shell, "the classifier mutation this scenario is built to prove was detected did not apply");
    shell = next;
  }
  return withTempRoot("ci-changes-", (root) => classifyIn(root, shell, files, event));
}

function classifyIn(root, shell, files, event) {
  // `git` comes from a stub on PATH rather than from a real repository, the way the publish
  // job's self-check gets a fake transport and a fake `node` below: the rule under test is
  // what the classifier does with a file list, and how GitHub builds that list is not this
  // workflow's business. One bash spawn per scenario also keeps the whole suite cheap.
  writeFileSync(path.join(root, "filelist"), `${files.join("\n")}\n`);
  const stub = `#!/bin/sh
case "$1" in
  cat-file) exit 0 ;;
  diff)
    if [ "$2" = "-z" ]; then tr '\\n' '\\0' < "$CI_FILELIST"; else cat "$CI_FILELIST"; fi
    exit 0 ;;
esac
echo "unexpected git call: $*" >&2
exit 9
`;
  const gitStub = path.join(root, "bin", "git");
  mkdirSync(path.dirname(gitStub), { recursive: true });
  writeFileSync(gitStub, stub);
  chmodSync(gitStub, 0o755);
  const output = path.join(root, "output");
  writeFileSync(output, "");
  const script = path.join(root, "filter.sh");
  writeFileSync(script, shell);
  const run = spawnSync("bash", [posixPath(script)], {
    cwd: root,
    encoding: "utf8",
    env: {
      ...process.env,
      PATH: `${posixPath(path.join(root, "bin"))}:${process.env.PATH}`,
      CI_FILELIST: posixPath(path.join(root, "filelist")),
      CI_EVENT: event,
      CI_BASE: "1111111111222222222233333333334444444444",
      CI_BEFORE: ZERO_SHA,
      GITHUB_OUTPUT: posixPath(output),
    },
    timeout: 60000,
  });
  assert.equal(run.status, 0, `the filter step exited ${run.status}: ${run.stdout}${run.stderr}`);
  const pairs = readFileSync(output, "utf8").split(/\r?\n/).filter((line) => line.includes("="));
  assert.ok(pairs.length > 0, "the filter step wrote no outputs, so every gated job would run on every pull request");
  return Object.fromEntries(pairs.map((line) => [line.slice(0, line.indexOf("=")), line.slice(line.indexOf("=") + 1)]));
}
/** The `changes` output a job's `if:` skips on, checked to still be the fail-toward-running
 *  shape the workflow documents: wrapped in `always()`, gated on an explicit 'false'. */
function gatedOn(jobId) {
  const expr = scalarOf(job(workflow("ci"), jobId), "if");
  assert.ok(expr, `ci.yml's ${jobId} job declares no if: of its own`);
  assert.match(
    expr,
    /^always\(\) && \(github\.event_name != 'pull_request' \|\| needs\.changes\.outputs\./,
    `${jobId} no longer runs on every push and fails toward running when the changes job does not answer`,
  );
  const key = expr.match(/needs\.changes\.outputs\.([a-z-]+) != 'false'\)$/);
  assert.ok(key, `${jobId} skips on something other than an explicit 'false', so a missing output would skip it`);
  // A name the changes job never exports reads as "not 'false'" and so always runs, which
  // is the safe direction but a lie about coverage: the gate has to name a real output.
  const declared = (job(workflow("ci"), "changes").match(/^ +([a-z-]+): \$\{\{ steps\.filter\.outputs/gm) ?? [])
    .map((line) => line.match(/([a-z-]+):/)[1]);
  assert.ok(declared.includes(key[1]), `${jobId} gates on needs.changes.outputs.${key[1]}, which the changes job never exports`);
  return key[1];
}
const runsAsPull = (jobId, outputs) => outputs[gatedOn(jobId)] !== "false";
const tracked = (dir) => probe(["ls-files", dir], repoRoot).split(/\r?\n/).filter((line) => line !== "");

test("a pull request that only changes the remote worker runs that worker's suite", () => {
  const outputs = classify(["workers/remote/src/pairing.ts"]);
  // The whole truth table, not just the new column: the worker's TypeScript is compiled by
  // no Rust leg, so the kernel matrix stays skipped while the job that does test it runs.
  assert.deepEqual(
    outputs,
    { code: "false", scripts: "true", platform: "false", studio: "false", remote: "true", crash: "false", accounts: "false", forum: "false" },
    `a workers-only pull request is classified ${JSON.stringify(outputs)}`,
  );
  assert.equal(runsAsPull("remote-worker", outputs), true, "a workers-only pull request does not run the worker suite");
  // Non-vacuity, both directions. A filter that never enables the job is the hole this
  // lane replaced; a filter that never disables it is a job that lies about its coverage
  // by running on documentation.
  const never = classify(["workers/remote/src/pairing.ts"], { mutate: (shell) => shell.replace(/then remote=true; fi/, "then :; fi") });
  assert.equal(never.remote, "false", "this suite's own mutation failed to stop the worker job, so the assertion above reads YAML");
  const always = classify(["docs/adr/0006-new-lane.md"], { mutate: (shell) => shell.replace(/code=false; scripts=false; studio=false; remote=false/, "code=false; scripts=false; studio=false") });
  assert.equal(always.remote, "true", "the worker job also runs on a documentation-only pull request, so its green says nothing");
});

test("no committed file under the remote worker escapes the job that tests it", () => {
  const files = tracked("workers/remote");
  assert.ok(files.length > 0, "workers/remote holds no tracked files, so this pin is vacuous");
  // Every path the package ships — source, tests, lockfile, tsconfig, wrangler config — has
  // to reach the suite. A filter that names only `src/` would let a re-resolved lockfile
  // change the vitest under test while the job stayed skipped.
  const missed = files.filter((file) => !runsAsPull("remote-worker", classify([file])));
  assert.deepEqual(missed, [], `ci.yml's worker filter misses ${missed.join(", ")}`);
  // The suite the job runs exists; wiring a job to an empty package would be green coverage
  // of nothing, which is the failure mode this whole lane is about.
  const specs = readdirSync(new URL("../workers/remote/src/", import.meta.url)).filter((name) => name.endsWith(".test.ts"));
  assert.ok(specs.length > 0, "workers/remote/src holds no *.test.ts for the job to run");
});

test("a pull request that only changes the crash worker runs that worker's suite", () => {
  const outputs = classify(["workers/crash-report/src/index.test.ts"]);
  assert.deepEqual(
    outputs,
    { code: "false", scripts: "true", platform: "false", studio: "false", remote: "false", crash: "true", accounts: "false", forum: "false" },
    `a crash-worker-only pull request is classified ${JSON.stringify(outputs)}`,
  );
  assert.equal(runsAsPull("crash-worker", outputs), true, "a crash-report change does not run that worker's suite");
  // Non-vacuity: a filter that never lets the job run is a leg that reads as coverage.
  const never = classify(["workers/crash-report/src/index.test.ts"], { mutate: (shell) => shell.replace(/then crash=true; fi/, "then :; fi") });
  assert.equal(never.crash, "false", "this suite's own mutation failed to stop the crash job, so the assertion above reads YAML");
});

test("no committed file under the crash worker escapes the job that tests it", () => {
  const files = tracked("workers/crash-report");
  assert.ok(files.length > 0, "workers/crash-report holds no tracked files, so this pin is vacuous");
  const missed = files.filter((file) => !runsAsPull("crash-worker", classify([file])));
  assert.deepEqual(missed, [], `ci.yml's crash filter misses ${missed.join(", ")}`);
  const specs = readdirSync(new URL("../workers/crash-report/src/", import.meta.url)).filter((name) => name.endsWith(".test.ts"));
  assert.ok(specs.length > 0, "workers/crash-report/src holds no *.test.ts for the job to run");
});

test("the crash worker job installs the lockfile and runs the suite, and cannot pass by skipping", () => {
  const body = job(workflow("ci"), "crash-worker");
  const lines = commandLines(stepsOf(body));
  const installed = rank(lines, /^(?:run: )?npm ci\b/);
  assert.ok(installed, "the crash job never runs npm ci, so the suite would run on whatever the image provides");
  const bin = rank(lines, /^(?:run: )?test -x node_modules\/\.bin\/vitest$/);
  assert.ok(bin, "nothing checks that a local vitest was installed before one is used");
  const tscBin = rank(lines, /^(?:run: )?test -x node_modules\/\.bin\/tsc$/);
  assert.ok(tscBin, "nothing checks that a local tsc was installed before the crash typecheck runs one");
  const pinned = rank(lines, /\["vitest", "typescript"\]/);
  assert.ok(pinned, "the crash job no longer compares the installed toolchain against the lockfile's versions");
  const suite = rank(lines, /^(?:run: )?npm test\s*$/);
  assert.ok(suite, "the crash job installs but never runs the suite");
  const types = rank(lines, /^(?:run: )?npm run typecheck\s*$/);
  assert.ok(types, "the crash job never type-checks the package");
  assert.ok(runsAfter(bin, installed) && runsAfter(tscBin, installed), "the local binaries are checked before the install that produces them");
  assert.ok(runsAfter(pinned, bin) && runsAfter(suite, pinned), "the crash job runs its suite before it pins the toolchain");
  assert.ok(runsAfter(types, tscBin) && runsAfter(types, suite),
    "the crash job type-checks before the install produced its compiler, or before the suite it must not decide");
  assert.doesNotMatch(code(body), /continue-on-error|\|\| true|\|\| :\s*$/, "a crash job failure is absorbed, which is the silent skip this lane replaces");
  assert.match(body, /^ +working-directory: workers\/crash-report$/m, "the crash steps do not run in the package's own directory");
  assert.match(body, /^ +timeout-minutes: \d+$/m, "the crash job declares no ceiling, so a hung install holds a runner");
});

/** The importer versions a pnpm lockfile pins, read the way the leg's own step reads them. */
function pnpmLockedVersions(pkg) {
  const lines = readFileSync(new URL(`../${pkg}/pnpm-lock.yaml`, import.meta.url), "utf8").split(/\r?\n/);
  const out = {};
  for (const name of ["vitest", "typescript"]) {
    const at = lines.findIndex((line) => line === "      " + name + ":");
    assert.ok(at > -1 && (lines[at + 2] ?? "").startsWith("        version: "), `${pkg} holds no importer version for ${name}`);
    out[name] = lines[at + 2].slice(17);
  }
  return out;
}

/** The leg's real read-back step, executed against the committed lockfile and a fixture
 *  node_modules whose versions are the scenario: a check that cannot fail is the silent
 *  skip, so one case must be red. */
function runLegReadback(jobId, pkg, installed) {
  const step = stepsOf(job(workflow("ci"), jobId)).find((body) => /pnpm-lock\.yaml/.test(body) && /"vitest"/.test(body));
  assert.ok(step, `${jobId} has no lockfile read-back step to run`);
  const shell = runBody(step, `${jobId} read-back step`);
  return withTempRoot("leg-readback-", (root) => {
    writeFileSync(path.join(root, "pnpm-lock.yaml"), readFileSync(new URL(`../${pkg}/pnpm-lock.yaml`, import.meta.url), "utf8"));
    for (const [name, version] of Object.entries(installed)) {
      mkdirSync(path.join(root, "node_modules", name), { recursive: true });
      writeFileSync(path.join(root, "node_modules", name, "package.json"), JSON.stringify({ version }));
    }
    const run = spawnSync("bash", ["-c", shell], { cwd: root, encoding: "utf8", timeout: 60000 });
    return { status: run.status, out: `${run.stdout ?? ""}${run.stderr ?? ""}` };
  });
}

test("a pull request that only changes the accounts worker runs that worker's suite", () => {
  const outputs = classify(["workers/accounts/src/routes/auth.test.ts"]);
  assert.deepEqual(
    outputs,
    { code: "false", scripts: "true", platform: "false", studio: "false", remote: "false", crash: "false", accounts: "true", forum: "false" },
    `an accounts-only pull request is classified ${JSON.stringify(outputs)}`,
  );
  assert.equal(runsAsPull("accounts-worker", outputs), true, "an accounts change does not run that worker's suite");
  // Non-vacuity: a filter that never lets the job run is a leg that reads as coverage.
  const never = classify(["workers/accounts/src/routes/auth.test.ts"], { mutate: (shell) => shell.replace(/then accounts=true; fi/, "then :; fi") });
  assert.equal(never.accounts, "false", "this suite's own mutation failed to stop the accounts job, so the assertion above reads YAML");
});

test("no committed file under the accounts worker escapes the job that tests it", () => {
  const files = tracked("workers/accounts");
  assert.ok(files.length > 0, "workers/accounts holds no tracked files, so this pin is vacuous");
  const missed = files.filter((file) => !runsAsPull("accounts-worker", classify([file])));
  assert.deepEqual(missed, [], `ci.yml's accounts filter misses ${missed.join(", ")}`);
  const specs = files.filter((file) => file.endsWith(".test.ts"));
  assert.ok(specs.length > 0, "workers/accounts holds no committed *.test.ts for the job to run");
});

test("the accounts worker job installs the locked tree, runs the suite, and cannot pass by skipping", () => {
  const body = job(workflow("ci"), "accounts-worker");
  const lines = commandLines(stepsOf(body));
  const installed = rank(lines, /^(?:run: )?pnpm install --frozen-lockfile$/);
  assert.ok(installed, "the accounts job never runs the frozen install, so a tree that drifted from the lockfile could ship");
  const drifted = rank(lines, /^(?:run: )?pnpm install(?!.*--frozen-lockfile)/);
  assert.equal(drifted, null, "the accounts job installs an unpinned tree somewhere");
  const bin = rank(lines, /^(?:run: )?test -x node_modules\/\.bin\/vitest$/);
  assert.ok(bin, "nothing checks that a local vitest was installed before one is used");
  const pinned = rank(lines, /\["vitest", "typescript"\]/);
  assert.ok(pinned, "the accounts job no longer compares the installed toolchain against the lockfile's versions");
  const suite = rank(lines, /^(?:run: )?pnpm test\s*$/);
  assert.ok(suite, "the accounts job installs but never runs the suite");
  const types = rank(lines, /^(?:run: )?pnpm typecheck\s*$/);
  assert.ok(types, "the accounts job never type-checks the package");
  assert.ok(runsAfter(bin, installed), "the local binaries are checked before the install that produces them");
  assert.ok(runsAfter(pinned, bin) && runsAfter(suite, pinned) && runsAfter(types, suite),
    "the accounts job runs its suite before it pins the toolchain, or type-checks before it tests");
  assert.doesNotMatch(code(body), /--no-frozen-lockfile/, "the accounts job tolerates a lockfile the manifests no longer match");
  assert.doesNotMatch(code(body), /continue-on-error|\|\| true|\|\| :\s*$/, "an accounts job failure is absorbed, which is the silent skip this lane replaces");
  assert.match(body, /^ +needs: changes$/m, "the accounts job does not wait for the classifier");
  assert.match(body, /^ +working-directory: workers\/accounts$/m, "the accounts steps do not run in the package's own directory");
  assert.match(body, /^ +timeout-minutes: \d+$/m, "the accounts job declares no ceiling, so a hung install holds a runner");
  assert.match(body, /^ +node-version: "22"$/m, "the accounts leg tests a node version its deploy workflow does not ship");
  assert.match(body, /^ +version: 10$/m, "the accounts leg moved pnpm off major 10, which stops reading the lockfile's pnpm.overrides");
  assert.match(body, /persist-credentials: false/, "the accounts checkout keeps write credentials");
  for (const action of [
    "actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1",
    "actions/setup-node@8fccf151e3ba8038c300f83b40c8fd1e94f9c5ce",
    "pnpm/action-setup@73e46992e05b19abd31f2f3c20e0e7370d762115",
  ]) {
    assert.ok(body.includes(action), `the accounts job no longer pins ${action.split("@")[0]} to the SHA its neighbours use`);
  }
});

// The read-back is the step that makes the frozen install honest, so it is executed rather
// than read: agreement with the committed lockfile must pass, and the two ways an install
// can betray the lockfile — a substituted version, an absent package — must redden it.
test("the accounts read-back reddens when the installed tree is not the committed one", () => {
  const locked = pnpmLockedVersions("workers/accounts");
  const agree = runLegReadback("accounts-worker", "workers/accounts", locked);
  assert.equal(agree.status, 0, `the read-back rejects the versions its own lockfile names: ${agree.out}`);
  const drift = runLegReadback("accounts-worker", "workers/accounts", { ...locked, vitest: "9.9.9" });
  assert.notEqual(drift.status, 0, "the accounts read-back accepts a vitest no lockfile resolved, so the pin above is decoration");
  assert.match(drift.out, /vitest resolved 9\.9\.9/, "a drifted install is not reported with its cause");
  const absent = runLegReadback("accounts-worker", "workers/accounts", { typescript: locked.typescript });
  assert.notEqual(absent.status, 0, "the accounts read-back passes with vitest missing from the installed tree");
});

test("a pull request that only changes the forum worker runs that worker's suite", () => {
  const outputs = classify(["workers/forum/src/antispam.test.ts"]);
  assert.deepEqual(
    outputs,
    { code: "false", scripts: "true", platform: "false", studio: "false", remote: "false", crash: "false", accounts: "false", forum: "true" },
    `a forum-only pull request is classified ${JSON.stringify(outputs)}`,
  );
  assert.equal(runsAsPull("forum-worker", outputs), true, "a forum change does not run that worker's suite");
  // Non-vacuity: a filter that never lets the job run is a leg that reads as coverage.
  const never = classify(["workers/forum/src/antispam.test.ts"], { mutate: (shell) => shell.replace(/then forum=true; fi/, "then :; fi") });
  assert.equal(never.forum, "false", "this suite's own mutation failed to stop the forum job, so the assertion above reads YAML");
});

test("no committed file under the forum worker escapes the job that tests it", () => {
  const files = tracked("workers/forum");
  assert.ok(files.length > 0, "workers/forum holds no tracked files, so this pin is vacuous");
  const missed = files.filter((file) => !runsAsPull("forum-worker", classify([file])));
  assert.deepEqual(missed, [], `ci.yml's forum filter misses ${missed.join(", ")}`);
  const specs = files.filter((file) => file.endsWith(".test.ts"));
  assert.ok(specs.length > 0, "workers/forum holds no committed *.test.ts for the job to run");
});

test("the forum worker job installs the locked tree, runs the suite, and cannot pass by skipping", () => {
  const body = job(workflow("ci"), "forum-worker");
  const lines = commandLines(stepsOf(body));
  const installed = rank(lines, /^(?:run: )?pnpm install --frozen-lockfile$/);
  assert.ok(installed, "the forum job never runs the frozen install, so a tree that drifted from the lockfile could ship");
  const drifted = rank(lines, /^(?:run: )?pnpm install(?!.*--frozen-lockfile)/);
  assert.equal(drifted, null, "the forum job installs an unpinned tree somewhere");
  const bin = rank(lines, /^(?:run: )?test -x node_modules\/\.bin\/vitest$/);
  assert.ok(bin, "nothing checks that a local forum vitest was installed before one is used");
  const pinned = rank(lines, /\["vitest", "typescript"\]/);
  assert.ok(pinned, "the forum job no longer compares the installed toolchain against the lockfile's versions");
  const suite = rank(lines, /^(?:run: )?pnpm test\s*$/);
  assert.ok(suite, "the forum job installs but never runs the suite");
  const types = rank(lines, /^(?:run: )?pnpm typecheck\s*$/);
  assert.ok(types, "the forum job never type-checks the package");
  assert.ok(runsAfter(bin, installed), "the local binaries are checked before the install that produces them");
  assert.ok(runsAfter(pinned, bin) && runsAfter(suite, pinned) && runsAfter(types, suite),
    "the forum job runs its suite before it pins the toolchain, or type-checks before it tests");
  assert.doesNotMatch(code(body), /--no-frozen-lockfile/, "the forum job tolerates a lockfile the manifests no longer match");
  assert.doesNotMatch(code(body), /continue-on-error|\|\| true|\|\| :\s*$/, "a forum job failure is absorbed, which is the silent skip this lane replaces");
  assert.match(body, /^ +needs: changes$/m, "the forum job does not wait for the classifier");
  assert.match(body, /^ +working-directory: workers\/forum$/m, "the forum steps do not run in the package's own directory");
  assert.match(body, /^ +timeout-minutes: \d+$/m, "the forum job declares no ceiling, so a hung install holds a runner");
  assert.match(body, /^ +node-version: "24"$/m, "the forum leg tests a node version its deploy workflow does not ship");
  assert.match(body, /^ +version: 10$/m, "the forum leg moved pnpm off major 10, which stops reading the lockfile's pnpm.overrides");
  assert.match(body, /persist-credentials: false/, "the forum checkout keeps write credentials");
  for (const action of [
    "actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1",
    "actions/setup-node@8fccf151e3ba8038c300f83b40c8fd1e94f9c5ce",
    "pnpm/action-setup@73e46992e05b19abd31f2f3c20e0e7370d762115",
  ]) {
    assert.ok(body.includes(action), `the forum job no longer pins ${action.split("@")[0]} to the SHA its neighbours use`);
  }
});

test("the forum read-back reddens when the installed tree is not the committed one", () => {
  const locked = pnpmLockedVersions("workers/forum");
  const agree = runLegReadback("forum-worker", "workers/forum", locked);
  assert.equal(agree.status, 0, `the forum read-back rejects the versions its own lockfile names: ${agree.out}`);
  const drift = runLegReadback("forum-worker", "workers/forum", { ...locked, vitest: "9.9.9" });
  assert.notEqual(drift.status, 0, "the forum read-back accepts a vitest no lockfile resolved, so the pin above is decoration");
  assert.match(drift.out, /vitest resolved 9\.9\.9/, "a drifted forum install is not reported with its cause");
  const absent = runLegReadback("forum-worker", "workers/forum", { typescript: locked.typescript });
  assert.notEqual(absent.status, 0, "the forum read-back passes with vitest missing from the installed tree");
});

// The same hole on the other leg: `release-notes-scripts` and its Windows twin are the only
// jobs that run this suite, and the suite executes ci.yml's and deploy-remote.yml's real gate
// bodies and reads workers/remote's lockfile, package, and wrangler config. None of those paths
// was in the `scripts` filter, so a pull request confined to them could merge while the pin that
// guards them never ran — measured on the merged a5c17ba826 and e1344e14dd, each of which moved
// workers/remote/package-lock.json with no `scripts/` file and skipped this suite entirely.
const SCRIPT_LEGS = ["release-notes-scripts", "release-notes-scripts-windows"];
// The install step every Rust leg shares. It is pinned below, so the directory joins the
// surfaces whose change owes these suites a run.
const TOOLCHAIN_ACTION = ".github/actions/rust-toolchain/action.yml";

// A leg that lets rustup resolve the pin inside a cargo invocation pays the download in
// whichever step asks first, and its compiler is decided there instead of by the leg.
const cargoLegs = () => {
  const found = [];
  for (const name of workflowNames()) {
    const text = workflow(name);
    for (const id of jobIds(text)) {
      const steps = stepsOf(job(text, id));
      const commands = commandLines(steps)
        .flat()
        .filter((line) => /^(-\s+)?(run:\s*)?cargo\s/.test(line));
      if (commands.length === 0) continue;
      found.push({
        name,
        id,
        installs: steps.filter((step) => /uses:\s*\.\/\.github\/actions\/rust-toolchain\b/.test(step)).length,
      });
    }
  }
  return found;
};

// The floor is the tree's own cargo-job count, read from a workflow's indentation alone: it
// shares no job, step, or command helper with cargoLegs(), so a drift in that chain leaves
// this count standing and reddens the pin, while a retired workflow moves both sides.
const cargoJobsFromText = () => {
  const ids = new Set();
  for (const name of workflowNames()) {
    let inJobs = false;
    let id = null;
    for (const line of code(workflow(name)).split(/\r?\n/)) {
      if (line.startsWith("jobs:")) inJobs = true;
      const key = inJobs ? line.match(/^ {2}([a-z][\w-]*):$/) : null;
      if (key) id = key[1];
      else if (id && /^ {6,}(?:- )?(?:run: )?cargo\s/.test(line)) ids.add(`${name}#${id}`);
    }
  }
  return [...ids];
};

test("every leg that runs cargo installs the pinned toolchain as its own step", () => {
  const legs = cargoLegs();
  const onDisk = cargoJobsFromText();
  assert.ok(onDisk.length > 0, "no cargo command line was read from any workflow: the tree is not being read");
  assert.ok(legs.length >= onDisk.length,
    `only ${legs.length} cargo legs were read where the workflows declare ${onDisk.length}: the enumeration is wrong`);
  const uninstalled = legs.filter((leg) => leg.installs === 0).map((leg) => `${leg.name}#${leg.id}`);
  assert.deepEqual(uninstalled, [], `these legs run cargo with no install step: ${uninstalled.join(", ")}`);
  const direct = workflowNames().filter((name) => /uses:\s*dtolnay\/rust-toolchain/.test(code(workflow(name))));
  assert.deepEqual(direct, [],
    `${direct.join(", ")} installs a toolchain of its own, so the version is no longer decided in one place`);
});

test("no workflow names a toolchain version the pin file does not already say", () => {
  const toml = readFileSync(new URL("../rust-toolchain.toml", import.meta.url), "utf8");
  const channel = (toml.match(/^[ \t]*channel[ \t]*=[ \t]*"([^"]+)"/m) ?? [])[1];
  assert.ok(channel, "rust-toolchain.toml declares no channel this suite can read");
  const surfaces = [
    ...workflowNames().map((name) => [`.github/workflows/${name}.yml`, code(workflow(name))]),
    [TOOLCHAIN_ACTION, code(readFileSync(new URL(`../${TOOLCHAIN_ACTION}`, import.meta.url), "utf8"))],
  ];
  const named = surfaces.filter(([, text]) => text.includes(channel)).map(([where]) => where);
  assert.deepEqual(named, [],
    `${named.join(", ")} restates the pinned ${channel} instead of resolving it from rust-toolchain.toml`);
});

test("no change this suite pins can merge without running it", () => {
  const files = [
    // workflow-expressions.test.mjs parses every file in this directory, so a pull request
    // confined to one workflow owes the leg that reads it; naming each file from the tree
    // keeps the list from drifting when a workflow is added.
    ...workflowNames().map((name) => `.github/workflows/${name}.yml`),
    TOOLCHAIN_ACTION,
    "workers/remote/package-lock.json",
    ...tracked("workers"),
    // The staged-terminal pins read these two, so a drifted pin owes the leg that
    // runs them; naming the files rather than the directory keeps the list to what
    // is actually opened.
    "TUI/bundle.json",
    "TUI/startup.toml",
  ];
  assert.ok(files.length > 30, `the pinned surface is ${files.length} files: the directory was read wrong`);
  // Both legs run the identical suite, so both owe the identical filter: a twin gated
  // on another output would let a change prove itself on one platform only.
  const classified = files.map((file) => [file, classify([file])]);
  for (const leg of SCRIPT_LEGS) {
    const missed = classified.filter(([, outputs]) => !runsAsPull(leg, outputs)).map(([file]) => file);
    assert.deepEqual(missed, [], `ci.yml's scripts filter misses ${leg}: ${missed.join(", ")}`);
  }
  // Non-vacuity, one clause at a time: dropping either addition has to send its own paths back
  // to `false`, or the sweep above is reading the clauses that were always there.
  const dropWorkers = classify(["workers/remote/package-lock.json"], {
    mutate: (shell) => shell.split("|workers/|Core/crates").join("|Core/crates"),
  });
  assert.equal(dropWorkers.scripts, "false",
    "the workers/ clause this lane added is not what covers the worker paths above");
  const dropWorkflows = classify([".github/workflows/ci.yml"], {
    mutate: (shell) => shell.split("|\\.github/(actions|workflows)/").join(""),
  });
  assert.equal(dropWorkflows.scripts, "false",
    "the workflow clause this lane added is not what covers ci.yml above");
  // The widening to the local-action directory carries the install step on its own: narrowing
  // the group back to `workflows` has to leave that file unclassified, or the added alternative
  // is decoration and the suite would not run for a change to it.
  const dropActions = classify([TOOLCHAIN_ACTION], {
    mutate: (shell) => shell.split("(actions|workflows)").join("(workflows)"),
  });
  assert.equal(dropActions.scripts, "false",
    "the widened clause is not what covers the shared toolchain install step");
  const dropTui = classify(["TUI/bundle.json"], {
    mutate: (shell) => shell.split("|TUI/").join(""),
  });
  assert.equal(dropTui.scripts, "false",
    "the TUI clause this lane added is not what covers the staged-terminal inputs above");
  // The exclusions hold: widening the leg to the surfaces it pins must not turn it into a leg
  // that a documentation-only or Studio-only pull request spends a runner on. Lists, not just
  // single paths, because the classifier greps the whole diff — one unrelated file in a
  // documentation pull request must not pull the suite in.
  const skips = [
    // The clause is scoped to the workflows directory, not to `.github/` as a whole: a
    // file beside it owes no workflow-parser run.
    [".github/dependabot.yml"],
    ["Core/crates/safety/src/lib.rs"],
    ["GUI/desktop-tauri/src/boot.test.ts"],
    ["README.md"],
    ["docs/adr/0006-new-lane.md"],
    ["docs/adr/0006-new-lane.md", "docs/parity/LEDGER.md"],
    ["README.md", "docs/parity/LEDGER.md", "release-notes/tui/2026-12-19.md"],
  ];
  const skipLists = skips.map((list) => [list, classify(list)]);
  const widened = skipLists
    .filter(([, outputs]) => SCRIPT_LEGS.some((leg) => runsAsPull(leg, outputs)))
    .map(([list]) => list.join("+"));
  assert.deepEqual(widened, [], `the scripts legs now run on unrelated changes: ${widened.join(" | ")}`);
});

// The same hole under a third surface: `scripts/css-cascade.test.mjs` adjudicates the
// `!important` and layer order of the Studio sheets, and both scripts legs are its only runners.
// The filter named neither stylesheet directory nor the two sheets the checker reads outside
// them, so a pull request confined to the change class the suite exists to judge skipped it.
const CASCADE_DIRS = ["GUI/desktop-tauri/src/styles", "GUI/desktop-tauri/src/design"];
// Inputs outside both directories, read unconditionally by buildRepoCascade: a reworded
// bootstrap <style> or a moved tooltip sheet moves the model the suite reports on.
const CASCADE_INPUTS = ["GUI/desktop-tauri/index.html", "GUI/desktop-tauri/src/ui/tooltip.css"];

test("a pull request that only changes the Studio stylesheets runs the cascade suite", () => {
  const outputs = classify(["GUI/desktop-tauri/src/styles/app.css", "GUI/desktop-tauri/src/design/design.css"]);
  // The whole table, not just the new column: the shell is built by no Rust leg and tested by
  // studio-tauri.yml, so an arm that also moved `code` or `platform` would spend kernel
  // runners on a stylesheet and leave the shell's own legs deciding it twice.
  assert.deepEqual(
    outputs,
    { code: "false", scripts: "true", platform: "false", studio: "true", remote: "false", crash: "false", accounts: "false", forum: "false" },
    `a stylesheet-only pull request is classified ${JSON.stringify(outputs)}`,
  );
  for (const leg of SCRIPT_LEGS) {
    assert.equal(runsAsPull(leg, outputs), true, `a stylesheet-only pull request does not run ${leg}`);
  }
  // Non-vacuity, one clause at a time: each addition has to carry its own paths, or the
  // assertions above are reading the clauses that were already there.
  const dropDirs = classify(["GUI/desktop-tauri/src/styles/app.css"], {
    mutate: (shell) => shell.split("|GUI/desktop-tauri/src/(styles|design)/").join(""),
  });
  assert.equal(dropDirs.scripts, "false",
    "the stylesheet-directory clause this lane added is not what runs the legs for a .css path");
  const dropInputs = classify([CASCADE_INPUTS[0]], {
    mutate: (shell) => shell.split("|GUI/desktop-tauri/index\\.html$|GUI/desktop-tauri/src/ui/tooltip\\.css$").join(""),
  });
  assert.equal(dropInputs.scripts, "false",
    "the checker-input clause this lane added is not what runs the legs for those two files");
  // The other direction: widening the leg to the sheets must not turn it into a leg that
  // burns two runners on prose. The reset line, not this arm, is what keeps docs out, and
  // dropping one word of it proves the assertion below reads the filter rather than YAML.
  const always = classify(["docs/adr/0006-new-lane.md"], {
    mutate: (shell) => shell.replace("code=false; scripts=false;", "code=false;"),
  });
  assert.equal(always.scripts, "true",
    "this suite's own mutation failed to let documentation reach the scripts legs, so the check below reads YAML");
  assert.equal(runsAsPull("release-notes-scripts", classify(["docs/adr/0006-new-lane.md"])), false,
    "the scripts legs run on a documentation-only pull request, so their green says nothing");
});

test("no committed Studio stylesheet file escapes the cascade suite that adjudicates it", () => {
  for (const leg of SCRIPT_LEGS) {
    const steps = stepsOf(job(workflow("ci"), leg));
    const lists = commandLines(steps).flat().filter((line) => line.includes("node --test"));
    assert.ok(lists.some((line) => line.includes("scripts/css-cascade.test.mjs")),
      `${leg} no longer runs the cascade suite, so the arm above gates a leg that never adjudicates it`);
  }
  const files = [
    ...CASCADE_DIRS.flatMap((dir) => tracked(dir)),
    ...CASCADE_INPUTS.filter((file) => existsSync(new URL(`../${file}`, import.meta.url))),
  ];
  assert.ok(files.length > 100, `the stylesheet surface is ${files.length} files: the directories were read wrong`);
  assert.ok(files.filter((file) => file.endsWith(".css")).length > 90, "the sweep holds almost no .css file");
  const classified = files.map((file) => [file, classify([file])]);
  for (const leg of SCRIPT_LEGS) {
    const missed = classified.filter(([, outputs]) => !runsAsPull(leg, outputs)).map(([file]) => file);
    assert.deepEqual(missed, [], `ci.yml's scripts filter misses ${leg}: ${missed.join(", ")}`);
  }
  // Widening to the sheets must not widen past them: the shell's components and specs are
  // covered by studio-tauri.yml, and every other Studio path keeps its old classification.
  const stayedOut = [
    "GUI/desktop-tauri/src/ui/tooltip.vue",
    "GUI/desktop-tauri/package.json",
    "GUI/desktop-tauri/src/main.ts",
    "GUI/desktop-tauri/src-tauri/Cargo.toml",
  ].filter((file) => runsAsPull("release-notes-scripts", classify([file])));
  assert.deepEqual(stayedOut, [], `the scripts legs now run on Studio paths the suite never reads: ${stayedOut.join(", ")}`);
});

test("an unrelated pull request spends nothing on the worker job", () => {
  const cases = [
    ["docs/adr/0006-new-lane.md", { remote: "false", code: "false", studio: "false", accounts: "false", forum: "false" }],
    ["GUI/desktop-tauri/src/boot.test.ts", { remote: "false", code: "false", studio: "true", accounts: "false", forum: "false" }],
    ["Core/crates/safety/src/lib.rs", { remote: "false", code: "true", studio: "false", platform: "true", accounts: "false", forum: "false" }],
    ["workers/forum/src/antispam.test.ts", { remote: "false", crash: "false", accounts: "false" }],
    ["workers/accounts/src/routes/auth.test.ts", { remote: "false", crash: "false", forum: "false" }],
  ];
  const problems = [];
  for (const [file, want] of cases) {
    const outputs = classify([file]);
    for (const [key, value] of Object.entries(want)) {
      if (outputs[key] !== value) {
        problems.push(`${file}: ${key}=${outputs[key]}, expected ${value}`);
      }
    }
  }
  assert.deepEqual(problems, [], `the path classifier moved: ${problems.join(" | ")}`);
  // Each worker job installs exactly one package, so none may claim another's paths:
  // the accounts and forum legs this lane adds stay out of documentation and of each
  // other's tree, the way the remote and crash legs stay out of all three.
  assert.equal(runsAsPull("remote-worker", classify(["workers/accounts/src/routes/auth.test.ts"])), false,
    "the worker job now claims to cover a package it does not install");
  assert.equal(runsAsPull("crash-worker", classify(["workers/accounts/src/routes/auth.test.ts"])), false,
    "the crash job now claims to cover a package it does not install");
  assert.equal(runsAsPull("accounts-worker", classify(["workers/forum/src/antispam.test.ts"])), false,
    "the accounts job now claims to cover a package it does not install");
  assert.equal(runsAsPull("forum-worker", classify(["workers/accounts/src/routes/auth.test.ts"])), false,
    "the forum job now claims to cover a package it does not install");
  assert.equal(runsAsPull("accounts-worker", classify(["docs/adr/0006-new-lane.md"])), false,
    "the accounts job runs on documentation, so its green says nothing");
  assert.equal(runsAsPull("forum-worker", classify(["docs/adr/0006-new-lane.md"])), false,
    "the forum job runs on documentation, so its green says nothing");
});

test("the worker job installs the lockfile, runs the pinned suite, and cannot pass by skipping", () => {
  const body = job(workflow("ci"), "remote-worker");
  const lines = commandLines(stepsOf(body));
  // A step may write its command as `run: npm test` on one line or as a literal block,
  // and the order is the property here, so both spellings are read as the same command.
  const installed = rank(lines, /^(?:run: )?npm ci\b/);
  assert.ok(installed, "the worker job never runs npm ci, so the suite would run on whatever the image provides");
  const bin = rank(lines, /^(?:run: )?test -x node_modules\/\.bin\/vitest$/);
  assert.ok(bin, "nothing checks that a local vitest was installed before one is used");
  const pinned = rank(lines, /\["vitest", "typescript"\]/);
  assert.ok(pinned, "the job no longer compares the installed toolchain against the lockfile's versions");
  const suite = rank(lines, /^(?:run: )?npm test\s*$/);
  assert.ok(suite, "the worker job installs but never runs the suite");
  const types = rank(lines, /^(?:run: )?npm run typecheck\s*$/);
  assert.ok(types, "the worker job never type-checks the package");
  assert.ok(runsAfter(bin, installed), "the local binaries are checked before the install that produces them");
  assert.ok(runsAfter(pinned, bin) && runsAfter(suite, pinned) && runsAfter(types, suite),
    "the job runs its suite before it pins the toolchain, or type-checks before it tests");
  // `npm install` would let the tree drift from the lockfile the version step reads, and a
  // tolerated failure is the silent skip in a different costume.
  assert.doesNotMatch(code(body), /^npm install\b/m, "the worker job resolves a tree instead of installing the locked one");
  assert.doesNotMatch(code(body), /continue-on-error|\|\| true|\|\| :\s*$/, "a worker job failure is absorbed, which is the silent skip this lane replaces");
  assert.match(body, /^ +working-directory: workers\/remote$/m, "the worker steps do not run in the package's own directory");
  assert.match(body, /^ +timeout-minutes: \d+$/m, "the worker job declares no ceiling, so a hung install holds a runner");
});

test("the remote worker's lockfile installs from the registry npm ci will use", () => {
  const lock = JSON.parse(readFileSync(new URL("../workers/remote/package-lock.json", import.meta.url), "utf8"));
  // npm 12 refuses a `resolved` URL that is not the configured registry — `EALLOWREMOTE`,
  // "Fetching packages of type remote have been disabled" — and a lockfile generated through
  // a mirror carries one for every package. Measured 2026-12-18: `npm ci` on the committed
  // file failed with 207 such entries and installed cleanly once the hosts matched, so this
  // job's suite would have been red on its first run.
  const hosts = [...new Set(Object.values(lock.packages).filter((p) => p.resolved).map((p) => new URL(p.resolved).host))];
  assert.deepEqual(hosts, ["registry.npmjs.org"], `npm ci cannot install this lockfile against the public registry: ${hosts.join(", ")}`);
  const pkg = JSON.parse(readFileSync(new URL("../workers/remote/package.json", import.meta.url), "utf8"));
  const problems = [];
  for (const name of ["vitest", "typescript"]) {
    const entry = lock.packages[`node_modules/${name}`];
    if (!entry) {
      problems.push(`${name} is not in the lockfile`);
      continue;
    }
    // The same major the package declares, so the suite runs on the toolchain the maintainer
    // pinned rather than one a mirror or a stale range quietly substituted.
    const declared = pkg.devDependencies[name]?.replace(/^[\^~>=<]*/, "");
    if (!declared || declared.split(".")[0] !== entry.version.split(".")[0]) {
      problems.push(`${name} is locked at ${entry.version} against the declared ${pkg.devDependencies[name]}`);
    }
  }
  assert.deepEqual(problems, [], `the worker toolchain pins disagree: ${problems.join(" | ")}`);
});

// The preview gate's assertions and the post-deploy probe both read like prose until a
// release runs them, and both were wrong in ways that only a run shows: `grep -q 'KV
// Namespace'` passes for any KV namespace at all, and the probe answered a throttled 429
// with the sentence reserved for a missing binding. Both blocks are therefore executed —
// the first against captured wrangler output, the second against a fetch whose statuses
// are the scenario.
const DRY_RUN_BINDINGS = [
  "Total Upload: 26.30 KiB / gzip: 6.99 KiB",
  "Your Worker has access to the following bindings:",
  "Binding                                             Resource",
  "env.RELAY (RelayRoom)                               Durable Object",
  "env.PAIRS (PairLedger)                              Durable Object",
  "env.PAIRING (e6dea7916018417e92c71ad7b6467bd1)      KV Namespace",
  "",
  "--dry-run: exiting now.",
  "",
].join("\n");

/** The `Preview the release` step's shell, run with wrangler replaced by a captured log. */
function runDryRunGate(log, { mutate = null } = {}) {
  const step = stepsOf(job(workflow("deploy-remote"), "deploy")).find((body) => /wrangler deploy --dry-run/.test(body));
  assert.ok(step, "deploy-remote.yml no longer previews the release through a dry run");
  let shell = runBody(step, "the release preview step");
  const pipeline = 'npx wrangler deploy --dry-run | tee "$RUNNER_TEMP/dry-run.log"';
  assert.ok(shell.includes(pipeline), "the preview step no longer writes the dry run to $RUNNER_TEMP/dry-run.log");
  shell = shell.split(pipeline).join('cp "$DRY_FIXTURE" "$RUNNER_TEMP/dry-run.log"');
  if (mutate !== null) {
    const next = mutate(shell);
    assert.notEqual(next, shell, "the preview-gate mutation this scenario is built to prove was detected did not apply");
    shell = next;
  }
  return withTempRoot("dryrun-gate-", (root) => runDryRunGateIn(root, shell, log));
}

function runDryRunGateIn(root, shell, log) {
  const temp = path.join(root, "rt");
  mkdirSync(temp, { recursive: true });
  // The step runs with workers/remote as its working directory, and the namespace it has to
  // name is read out of the committed config rather than remembered here.
  writeFileSync(path.join(root, "wrangler.jsonc"),
    readFileSync(new URL("../workers/remote/wrangler.jsonc", import.meta.url), "utf8"));
  const fixture = path.join(root, "fixture.log");
  writeFileSync(fixture, log);
  writeFileSync(path.join(root, "gate.sh"), shell);
  const run = spawnSync("bash", [posixPath(path.join(root, "gate.sh"))], {
    cwd: root,
    encoding: "utf8",
    env: { ...process.env, RUNNER_TEMP: posixPath(temp), DRY_FIXTURE: posixPath(fixture) },
    timeout: 60000,
  });
  return { status: run.status, out: `${run.stdout ?? ""}${run.stderr ?? ""}` };
}

test("the deploy gate names the PAIRING binding instead of any KV namespace", () => {
  const real = runDryRunGate(DRY_RUN_BINDINGS);
  assert.equal(real.status, 0, `the gate rejects the output wrangler actually prints: ${real.out}`);
  const repointed = DRY_RUN_BINDINGS.replace("env.PAIRING (e6dea7916018417e92c71ad7b6467bd1)",
    "env.PAIRING (00000000000000000000000000000000)");
  assert.notEqual(runDryRunGate(repointed).status, 0,
    "the gate accepts a PAIRING binding that points at a namespace other than the config's");
  assert.notEqual(runDryRunGate(DRY_RUN_BINDINGS.replace("env.PAIRING", "env.OTHERTHING")).status, 0,
    "the gate accepts a release that binds no PAIRING namespace");
  assert.notEqual(runDryRunGate(DRY_RUN_BINDINGS.replace("env.PAIRS (PairLedger)                              Durable Object\n", "")).status, 0,
    "the gate accepts a release that lost the PAIRS ledger");
  // Non-vacuity: the assertion this one replaced is satisfied by both broken releases, which
  // is exactly the hole. Without this run the pin above could be passing on its own weight.
  const generic = runDryRunGate(repointed, {
    mutate: (shell) => {
      const at = shell.indexOf("pairing_id=");
      assert.ok(at > -1, "the precise pairing check is no longer the tail of the preview step");
      return `${shell.slice(0, at)}grep -q 'KV Namespace' "$RUNNER_TEMP/dry-run.log"\n`;
    },
  });
  assert.equal(generic.status, 0, "the KV Namespace line is no longer what the old gate passed on, so the comparison above proves nothing");
});

const FAKE_FETCH = `
const plan = JSON.parse(process.env.PROBE_PLAN);
const calls = [];
globalThis.fetch = async (input) => {
  const where = new URL(String(input));
  calls.push(where.pathname);
  process.env.PROBE_CALLS && writeFileSync(process.env.PROBE_CALLS, calls.join("\\n") + "\\n");
  const queue = plan[where.pathname] ?? [200];
  const status = queue.length > 1 ? queue.shift() : queue[0];
  const body = where.pathname === "/v1/devices"
    ? { deviceId: "dev-1", deviceCredential: "cred-1" }
    : where.pathname.endsWith("/pair")
      ? { code: "123456" }
      : { deviceId: "dev-1", controlTicket: "ticket-1" };
  return {
    status,
    headers: { get: (name) => (name.toLowerCase() === "retry-after" ? "1" : null) },
    json: async () => body,
    text: async () => JSON.stringify(body),
  };
};
`;

/** The acceptance probe, run against a fetch whose per-path status queue is the scenario. */
function runAcceptance(plan, { mutate = null } = {}) {
  const step = stepsOf(job(workflow("deploy-remote"), "deploy")).find((body) => /Accept the deployed origin/.test(body));
  assert.ok(step, "deploy-remote.yml no longer accepts the deployed origin through the pairing path");
  const shell = runBody(step, "the acceptance step");
  const open = "node --input-type=module <<'NODE'";
  assert.ok(shell.includes(open), "the acceptance probe is no longer an ESM heredoc this harness can lift");
  let script = shell.slice(shell.indexOf(open) + open.length).replace(/\n[ \t]*NODE[ \t]*\r?\n?/, "\n");
  assert.ok(script.includes("acceptance passed"), "the acceptance probe no longer ends in the success sentence");
  if (mutate !== null) {
    const next = mutate(script);
    assert.notEqual(next, script, "the acceptance mutation this scenario is built to prove was detected did not apply");
    script = next;
  }
  return withTempRoot("accept-probe-", (root) => runAcceptanceIn(root, script, plan));
}

function runAcceptanceIn(root, script, plan) {
  const calls = path.join(root, "calls");
  writeFileSync(calls, "");
  writeFileSync(path.join(root, "probe.mjs"), `import { writeFileSync } from "node:fs";\n${FAKE_FETCH}${script}`);
  const run = spawnSync(process.execPath, [posixPath(path.join(root, "probe.mjs"))], {
    cwd: root,
    encoding: "utf8",
    env: { ...process.env, WORKER_URL: "https://reasonix-studio-web.test.dev", PROBE_PLAN: JSON.stringify(plan), PROBE_CALLS: calls },
    timeout: 120000,
  });
  return {
    status: run.status,
    out: `${run.stdout ?? ""}${run.stderr ?? ""}`,
    attempts: readFileSync(calls, "utf8").split(/\r?\n/).filter((line) => line !== ""),
  };
}

test("the acceptance probe waits out a transient status and reserves the migration sentence for a real one", () => {
  const mint = "/v1/devices/dev-1/pair";
  const healthy = runAcceptance({ "/v1/devices": [201], [mint]: [200], "/v1/pair/123456": [200] });
  assert.equal(healthy.status, 0, `a clean pairing path was rejected by the probe: ${healthy.out}`);
  assert.match(healthy.out, /acceptance passed against https:/, "the probe does not say what it proved");

  // The reported defect: the runner's shared address can be spend by the throttle the worker
  // ships, and that is not a broken release.
  const throttled = runAcceptance({ "/v1/devices": [201], [mint]: [429, 200], "/v1/pair/123456": [200] });
  assert.equal(throttled.status, 0, `a single 429 reddened a deploy that works: ${throttled.out}`);
  assert.match(throttled.out, /429 is transient/, "the probe retried without saying it was waiting out a status");
  assert.equal(throttled.attempts.filter((where) => where === mint).length, 2, "the probe did not retry the mint it was throttled on");

  // A 429 that never clears is still a red — with the cause it actually has.
  const stuck = runAcceptance({ "/v1/devices": [201], [mint]: [429], "/v1/pair/123456": [200] });
  assert.notEqual(stuck.status, 0, "a mint that stayed throttled was accepted");
  assert.match(stuck.out, /did not clear/, "a throttled deploy is reported without saying the throttle never cleared");
  assert.doesNotMatch(stuck.out, /v2 migration/, `a transient status is still blamed on the migration: ${stuck.out}`);

  // And a settled 404 still names the binding, which is the whole point of the step.
  const missing = runAcceptance({ "/v1/devices": [201], [mint]: [404], "/v1/pair/123456": [200] });
  assert.notEqual(missing.status, 0, "a mint that answers 404 was accepted");
  assert.match(missing.out, /PAIRS binding or an unapplied v2 migration/, "a missing binding is no longer named as one");
  assert.equal(missing.attempts.filter((where) => where === mint).length, 1, "a settled 404 was retried as if it were transient");

  // Non-vacuity: take the transient set away and the throttle case reverts to the misdiagnosis
  // this gate exists to avoid. If that run were green, the pins above would be reading YAML.
  const unclassified = runAcceptance({ "/v1/devices": [201], [mint]: [429, 200], "/v1/pair/123456": [200] }, {
    mutate: (script) => script.replace(/const transient = new Set\(\[[^\]]*\]\)/, "const transient = new Set([])"),
  });
  assert.notEqual(unclassified.status, 0, "removing the transient classification still leaves the throttled mint green, so the probe never depended on it");
  assert.match(unclassified.out, /v2 migration/, "the mutated probe did not re-create the migration misdiagnosis, so this harness is not running the real script");
});

// `TUI/bundle.json` is the only artifact this repository ships without building it, and
// nothing but the release leg reads it, so a drifted pin surfaces first as a failed
// release. These three hold the pin, the leg that consumes it, and the launch profiles.
const STAGING_STEP = "Stage the bundled terminal";
const stagingStep = () => {
  const found = stepsOf(job(workflow("release-studio-tauri"), "build")).find((step) => step.includes(`- name: ${STAGING_STEP}`));
  assert.ok(found, `the release build job has no ${STAGING_STEP} step`);
  return found;
};

test("the staged terminal's pin names a fixed release and identities of the declared shape", () => {
  const bundle = JSON.parse(readFileSync(new URL("../TUI/bundle.json", import.meta.url), "utf8"));
  for (const field of ["version", "url", "size_bytes", "sha256_zip", "sha256_exe"]) {
    assert.ok(bundle[field], `TUI/bundle.json declares no ${field}`);
  }
  // A moving tag makes one commit build two installers, which is the failure the
  // pin exists to prevent, so it is banned in both spellings.
  assert.notEqual(String(bundle.version), "latest", "TUI/bundle.json pins the moving `latest` tag");
  assert.ok(!/\/latest\//.test(bundle.url), "TUI/bundle.json downloads through the `latest` alias");
  assert.ok(bundle.url.includes(String(bundle.version)), `the url does not carry the pinned tag ${bundle.version}`);
  assert.ok(
    Number.isInteger(bundle.size_bytes) && bundle.size_bytes > 0,
    `TUI/bundle.json size_bytes is ${bundle.size_bytes}, not a positive integer`,
  );
  for (const field of ["sha256_zip", "sha256_exe"]) {
    assert.match(bundle[field], /^[0-9a-f]{64}$/, `TUI/bundle.json ${field} is not 64 lowercase hex`);
  }
});

test("the staging leg reads the pin, downloads, and weighs the bytes before it unpacks", () => {
  const lines = commandLines([stagingStep()]);
  const marks = [
    ["pin read", /Get-Content -LiteralPath "TUI\/bundle\.json"/],
    ["download", /^curl\.exe\b/],
    ["size", /\$got -ne \$wantSize/],
    ["archive digest", /Get-FileHash -Algorithm SHA256 -LiteralPath \$archive/],
    ["unpack", /^Expand-Archive\b/],
    ["binary digest", /Get-FileHash -Algorithm SHA256 -LiteralPath \$exe/],
    ["move", /^Move-Item\b/],
  ].map(([name, re]) => [name, rank(lines, re)]);
  for (const [name, at] of marks) {
    assert.ok(at, `the ${STAGING_STEP} step no longer has a ${name} line to order`);
  }
  // A short read is a different failure from a moved artifact, and collapsing the two
  // sends a maintainer to the wrong door: the size and the archive digest both have
  // to be taken before anything is expanded, and the binary digest before the move.
  for (const [later, earlier] of marks.slice(1).map((mark, i) => [mark, marks[i]])) {
    assert.ok(
      runsAfter(later[1], earlier[1]),
      `${STAGING_STEP} no longer takes its ${later[0]} after its ${earlier[0]}`,
    );
  }
});

// The order above guards the step by name. A second fetch tucked into that same step, or an
// address typed straight into a run line beside the pin that names it, would carry no weight and
// no digest and still leave the named step green, so the class of external fetches is read off
// the commands themselves.
const IS_FETCH = /(^|[\s("'=])((curl|wget)(\.exe)?|invoke-webrequest|iwr|start-bitstransfer)\b/i;
test("the release leg's external fetches take a pinned address and a guarded step", () => {
  const body = stepsOf(code(workflow("release-studio-tauri")));
  const fetchLines = commandLines(body).flat().filter((line) => IS_FETCH.test(line));
  // A filter that matches nothing turns both assertions below into a tautology, which is the
  // shape this suite already refuses: only judge a class that is inhabited.
  assert.ok(
    fetchLines.length > 0,
    "no fetch command runs anywhere in the Studio release leg: the class this test reads is empty, so it decides nothing",
  );
  // An address spelled into a run line is a second source of truth for the artifact. The byte
  // count and the digests can be lifted to match it, and then nothing left ties the package to
  // TUI/bundle.json, which is the only record of what this leg is meant to ship.
  const inline = fetchLines.filter((line) => /https?:\/\//.test(line));
  assert.deepEqual(inline, [], "these fetch commands name their address inline instead of taking it from a committed pin");
  const unheld = body
    .filter((step) => step.split(/\r?\n/).some((line) => IS_FETCH.test(line)))
    .filter((step) => !step.includes(`- name: ${STAGING_STEP}`));
  assert.deepEqual(
    unheld.map((step) => (step.match(/^ {6}- name: (.+)$/m) ?? [, "(unnamed)"])[1]),
    [],
    `these Studio release steps fetch outside ${STAGING_STEP}, which is the only leg held to a pin, a byte count, and a digest before the unpack`,
  );
});

test("the staged launch profiles reach only for a host the package lays down beside them", () => {
  const staged = stagingStep().match(/\$dest = "([^"]+)"/);
  assert.ok(staged, `the ${STAGING_STEP} step no longer declares the $dest it stages into`);
  const builder = readFileSync(new URL("../GUI/desktop-tauri/tools/build-host.mjs", import.meta.url), "utf8");
  const filled = builder.match(/^const destDir = join\(([^)]*)\)/m);
  assert.ok(filled, "build-host.mjs no longer declares the destDir it copies the host into");
  const segments = [...filled[1].matchAll(/"([^"]+)"/g)].map((part) => part[1]);
  const parent = staged[1].split("/").slice(0, -1);
  assert.deepEqual(
    parent.slice(-segments.length),
    segments,
    `${STAGING_STEP} stages into ${staged[1]}, whose parent is not the directory build-host.mjs fills`,
  );
  // `${RIKKA_TUI_EXE_DIR}` is the staged folder, so a `../` reference names the
  // package's own bin/ — the one thing about the layout this tree can vouch for.
  const startup = readFileSync(new URL("../TUI/startup.toml", import.meta.url), "utf8");
  const laid = new Set([...builder.matchAll(/binName:[^\n]*\?\s*"([^"]+)"/g)].map((name) => name[1]));
  assert.ok(laid.size > 0, "build-host.mjs names no binName: the set was read wrong");
  const siblings = [...startup.matchAll(/\$\{RIKKA_TUI_EXE_DIR\}\/\.\.\/([^\s"']+)/g)].map((name) => name[1]);
  assert.ok(siblings.length > 0, "TUI/startup.toml reaches for nothing outside the staged folder: the pattern was read wrong");
  const missing = siblings.filter((name) => !laid.has(name));
  assert.deepEqual(missing, [], `TUI/startup.toml names ${missing.join(", ")}, which nothing copies into the packaged bin/`);
});
