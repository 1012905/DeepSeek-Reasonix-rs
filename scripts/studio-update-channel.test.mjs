import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { chmodSync, existsSync, mkdirSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import { tempRootFor } from "./temp-root.mjs";

const dir = path.dirname(fileURLToPath(import.meta.url));
const channelScript = path.join(dir, "studio-update-channel.sh");

const REPO = "1012905/DeepSeek-Reasonix-rs";
const BRANCH = "studio-update";
const RAW_HOST = "https://raw.githubusercontent.com";
const FILE = "latest.json";

// git's canonical empty tree — `git hash-object -t tree /dev/null`. The transport
// names it as a literal, so this test names it as one too: if the two ever disagree,
// the branch gets cut at a tree that does not exist and GitHub says so.
const EMPTY_TREE = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
// The root commit the fake hands back, distinctive enough to prove the ref was cut at
// the commit the API returned rather than at some other id the script invented.
const ROOT_COMMIT = "c0ffee000000000000000000000000000000dead";

// The transport's whole surface: the ref probe, the two half of a contents read (the
// commit token and the raw body), the contents write, the three calls that cut a
// branch, and nothing else. Every other subcommand fails the run loudly, so a call
// the transport no longer makes cannot pass unnoticed here either.
//
// State: $COMMIT holds the bytes the branch has committed (a committed blob's sha is
// the optimistic-write token, so the byte count stands in for it — the transport only
// echoes back a token it read here and never interprets it), $SERVE holds what the
// public address answers, and the channel ref exists while $REF does.
//
// The error shape is gh's own, measured against api.github.com with gh 2.104 rather than
// invented here: `gh api -i` answers a failed request with its status line first
// (`HTTP/2.0 404 Not Found`), then the header block, then the JSON body, and writes
// `gh: <message> (HTTP <code>)` to stderr; `--silent` drops only the body. The transport
// classifies on the status line and on the body, so a stub that printed prose alone would
// let a prose-only classification pass.
const GH_STUB = `#!/bin/sh
echo "gh $*" >> "$CALLS"
if [ "$1" != "api" ]; then echo "unexpected gh call: $*" >&2; exit 99; fi
shift
method=GET
endpoint=""
jq=""
accept=""
fields=""
body=""
include=""
silent=""
while [ $# -gt 0 ]; do
  case "$1" in
    -X) method="$2"; shift 2 ;;
    --jq) jq="$2"; shift 2 ;;
    -H) accept="$accept $2"; shift 2 ;;
    -f) fields="$fields
$2"; shift 2 ;;
    --input) shift; if [ "$1" = "-" ]; then body="$(cat)"; shift; fi ;;
    -i|--include) include=1; shift ;;
    --silent) silent=1; shift ;;
    -*) shift ;;
    *) endpoint="$1"; shift ;;
  esac
done
# reply <code> <reason> <message>: the response, printed the way gh prints it, and a
# failing return for anything the transport has to treat as a failed request.
reply() {
  if [ -n "$include" ]; then
    printf 'HTTP/2.0 %s %s\\n' "$1" "$2"
    printf 'access-control-allow-origin: *\\r\\ncontent-type: application/json; charset=utf-8\\r\\n\\r\\n'
  fi
  if [ -z "$silent" ]; then
    if [ "$1" -ge 400 ]; then printf '{"message":"%s","status":"%s"}\\n' "$3" "$1"; else printf '{"sha":"0000000000000000000000000000000000000000"}\\n'; fi
  fi
  if [ "$1" -ge 400 ]; then echo "gh: $3 (HTTP $1)" >&2; return 1; fi
  return 0
}
file=""
ref=""
# --jq is a filter gh applies before it prints, and the transport reads every id with
# --jq .sha, so the fake has to answer the same way in both shapes.
emit_sha() {
  if [ "$jq" = ".sha" ]; then printf '%s\\n' "$1"; else printf '{"sha":"%s"}\\n' "$1"; fi
}
# The payloads go to stdin, so they are recorded alongside the call: the assertions
# about which shape was sent read this log and nothing else.
if [ -n "$body" ]; then echo "body: $body" >> "$CALLS"; fi
case "$endpoint" in
  */contents/*)
    tail="\${endpoint#*contents/}"
    file="\${tail%%\\?*}"
    if [ "$tail" != "$file" ]; then ref="\${tail#*ref=}"; fi
    ;;
esac
write() {
  if [ -n "$FAIL_PUT" ]; then
    reply 403 "Forbidden" "403: Resource not accessible by integration"
    return 1
  fi
  have=""
  if [ -f "$COMMIT/$file" ]; then have="$(wc -c < "$COMMIT/$file")"; fi
  # A write over bytes that exist has to carry the token this branch just handed back,
  # which is exactly what a stale token costs the transport: the refusal, then a retry
  # from the bytes whoever else committed.
  if ! printf '%s' "$body" | jq -e --arg sha "$have" --arg branch "$BRANCH" \\
    '((.sha // "") == $sha and .branch == $branch)' >/dev/null; then
    # The transport captures this stderr into a side file it reuses per attempt, so the
    # log is where a refused write is still visible after the retry succeeds.
    echo "refusal: Update is not a fast forward" >> "$CALLS"
    echo '{"message":"Update is not a fast forward"}' >&2
    return 1
  fi
  # tr because a jq built for Windows ends its output with CRLF, and a carriage return
  # must not become part of what the branch commits.
  printf '%s' "$body" | jq -j .content | tr -d '\\r' | base64 -d > "$COMMIT/$file"
  if [ -z "$SERVE_STALE" ]; then cp "$COMMIT/$file" "$SERVE/$file"; fi
  return 0
}
case "$endpoint" in
  */git/ref/heads/*)
    # REF_FAIL_ON is the outage that lands between two probes of one run: the ordinal
    # counts the ref probes already logged, so every probe before it answered normally.
    # REF_FAIL_WITH is what it answers, and only one of those is a missing branch.
    probes="$(grep -c 'git/ref/heads/' "$CALLS" 2>/dev/null)"
    probes="\${probes:-1}"
    if [ -n "$REF_FAIL_ON" ] && [ "$probes" -ge "$REF_FAIL_ON" ]; then
      case "x\${REF_FAIL_WITH:-500}" in
        # gh never reached the API, so there is no status line to classify at all.
        xdown) echo "error connecting to api.github.com" >&2; exit 1 ;;
        # A 403 whose body carries the words a missing path uses: prose and status
        # disagree here, and the status is the one that is a fact about the ref.
        x403nf) reply 403 "Forbidden" "Not Found" ;;
        x401) reply 401 "Unauthorized" "Bad credentials" ;;
        *) reply 500 "Internal Server Error" "500: server error" ;;
      esac
      exit 1
    fi
    if [ ! -f "$REF" ]; then reply 404 "Not Found" "Not Found"; exit 1; fi
    reply 200 "OK" ""
    exit $?
    ;;
  # The request the transport used to make, answered the way the real API answers it
  # (measured 2026-12-18): an empty tree array is refused, so a regression to a trees
  # call fails on GitHub's own words instead of on a stub that quietly allowed it.
  */git/trees)
    reply 422 "Unprocessable Entity" "Invalid tree info"
    exit 1
    ;;
  */git/commits)
    if [ -n "$FAIL_COMMITS" ]; then reply 500 "Internal Server Error" "500: server error"; exit 1; fi
    if ! printf '%s' "$body" | jq -e --arg tree "$EMPTY_TREE" \\
      '.tree == $tree and has("message") and ((.parents? // null) == null)' >/dev/null; then
      echo "gh: the root commit is not an empty tree without parents: $body" >&2
      exit 1
    fi
    emit_sha "$ROOT_COMMIT"
    exit 0
    ;;
  */git/refs)
    case "$fields" in
      *"ref=refs/heads/$BRANCH"*)
        # LOSE_RACE is the concurrent writer who got there first: their POST wins and
        # ours is refused, and the branch they cut serves the same purpose.
        if [ -n "$LOSE_RACE" ]; then : > "$REF"; reply 422 "Unprocessable Entity" "422: Reference already exists"; exit 1; fi
        if [ -n "$FAIL_REFS" ]; then reply 422 "Unprocessable Entity" "422: ref invalid"; exit 1; fi
        : > "$REF"
        exit 0
        ;;
    esac
    echo "gh: the created ref is not the channel: $fields" >&2
    exit 1
    ;;
  */contents/*)
    if [ "$method" = "PUT" ]; then write; exit $?; fi
    if [ "$ref" != "$BRANCH" ]; then echo "gh: read of ref $ref, not the channel" >&2; exit 1; fi
    case "$accept" in
      *vnd.github.raw*)
        if [ ! -f "$COMMIT/$file" ]; then reply 404 "Not Found" "Not Found"; exit 1; fi
        if [ "$FAIL" = "body" ]; then reply 500 "Internal Server Error" "500: server error"; exit 1; fi
        # CONCURRENT is another writer landing between this run's token read and its
        # PUT: the bytes on the branch move under us, so the token about to be sent is
        # already stale and the write has to be refused before the retry re-reads it.
        if [ -n "$CONCURRENT" ] && [ ! -f "$COMMIT/.raced" ]; then
          : > "$COMMIT/.raced"
          printf 'race' >> "$COMMIT/$file"
        fi
        if [ -n "$include" ]; then reply 200 "OK" ""; exit 0; fi
        cat "$COMMIT/$file"
        exit 0
        ;;
    esac
    # FAIL names what the token read answers. Only two of these are the path having no
    # committed bytes: a 404 for a ref that reads, and the specific message the API
    # reserves for a ref that does not. 500, 403 and a request that never got an answer
    # are an outage whatever their prose says.
    case "x\${FAIL:-none}" in
      xsha) reply 500 "Internal Server Error" "500: server error"; exit 1 ;;
      xref) reply 404 "Not Found" "No commit found for the ref studio-update"; exit 1 ;;
      x403nf) reply 403 "Forbidden" "Not Found"; exit 1 ;;
      x500nf) reply 500 "Internal Server Error" "Not Found"; exit 1 ;;
      xdown) echo "error connecting to api.github.com" >&2; exit 1 ;;
    esac
    if [ ! -f "$COMMIT/$file" ]; then reply 404 "Not Found" "Not Found"; exit 1; fi
    printf '%s\\n' "$(wc -c < "$COMMIT/$file")"
    exit 0
    ;;
esac
echo "unexpected gh api call: $method $endpoint" >&2
exit 99
`;

// The read-back goes through the address an installed client asks, so the fake answers
// out of its own directory — that is where a stale CDN body would live.
//
// It models the one property the real edge was measured to have on 2026-12-18: the cache key
// is the PATH, so the `?cb=` the transport carries is logged and then dropped, and what is
// served depends only on how many times the path has been asked for. A test that passes
// against this fake therefore passes on waiting, not on busting.
// The edge is asked one thing at a time, and the answer is the pair the transport reads: the
// status and the address it was actually answered at. SERVE_REDIRECT is the 3xx the transport
// refuses to follow — with no `-L`, curl reports the redirect itself, body and all, and leaves
// `url_effective` on the address that was asked; SERVE_HOP is the case a following curl would
// never report as anything but a success, where the answer arrives from another host.
const CURL_STUB = `#!/bin/sh
echo "curl $*" >> "$CALLS"
url=""
out=""
hdr=""
want=""
while [ $# -gt 0 ]; do
  case "$1" in
    -o) out="$2"; shift 2 ;;
    -D|--dump-header) hdr="$2"; shift 2 ;;
    -w|--write-out) want="$2"; shift 2 ;;
    --max-time) shift 2 ;;
    --proto|--proto-redir|--max-redirs) shift 2 ;;
    -*) shift ;;
    *) url="$1"; shift ;;
  esac
done
public="$RAW_HOST/$GITHUB_REPOSITORY/$BRANCH"
case "$url" in
  "$public"/*) ;;
  *) echo "curl: $url is not the channel address" >&2; exit 22 ;;
esac
name="\${url#$public/}"
# The bust is stripped here exactly as the edge strips it: two requests that differ only in
# their query string are the same cache entry, which is the whole measured finding.
path="\${name%%\\?*}"
# SERVE_DOWN is a probe that never gets an answer: no status, no body, a non-zero exit.
if [ -n "$SERVE_DOWN" ]; then echo "curl: (7) Failed to connect" >&2; exit 7; fi
# The reported answer, and the effective address it came from. A redirect is answered from the
# address that was asked: nothing here follows, and a hop that appears to have been followed is
# the case the transport must not attest to.
report() {
  case "$want" in *'%{http_code}'*) printf '%s %s\\n' "$1" "\${2:-$url}";; esac
}
if [ -n "$SERVE_REDIRECT" ]; then
  if [ -n "$hdr" ]; then printf 'HTTP/1.1 %s Moved Permanently\\r\\nlocation: %s\\r\\n\\r\\n' "$SERVE_REDIRECT" "$SERVE_LOCATION" > "$hdr"; fi
  if [ -n "$out" ]; then printf 'Moved\\n' > "$out"; fi
  report "$SERVE_REDIRECT"
  exit 0
fi
# SERVE_LATE is the propagation lag of an eventually consistent address: it keeps answering
# from its own copy until that many requests have been made, then it catches up with the
# bytes the branch committed.
if [ -n "$SERVE_LATE" ] && [ -f "$COMMIT/$path" ]; then
  if [ "$(grep -c '^curl ' "$CALLS")" -ge "$SERVE_LATE" ]; then cp "$COMMIT/$path" "$SERVE/$path"; fi
fi
if [ ! -f "$SERVE/$path" ]; then
  # Measured: a 404 from this host carries no Cache-Control at all, so there is no freshness
  # to wait out and the caller's floor is the right gap between probes.
  if [ -n "$hdr" ]; then printf 'HTTP/1.1 404 Not Found\\r\\nx-cache: MISS\\r\\nx-cache-hits: 0\\r\\n\\r\\n' > "$hdr"; fi
  if [ -n "$out" ]; then printf '404: Not Found\\n' > "$out"; fi
  report 404
  exit 0
fi
# A 200 advertises the freshness this repository's channel answers with: max-age=300 and no
# Age header, which is why the transport waits the whole window rather than a fixed five seconds.
if [ -n "$hdr" ]; then
  printf 'HTTP/1.1 200 OK\\r\\ncache-control: max-age=%s\\r\\n' "\${SERVE_MAXAGE:-300}" > "$hdr"
  if [ -n "$SERVE_MAXAGE_EXTRA" ]; then printf 'cache-control: %s\\r\\n' "$SERVE_MAXAGE_EXTRA" >> "$hdr"; fi
  if [ -n "$SERVE_AGE" ]; then printf 'age: %s\\r\\n' "$SERVE_AGE" >> "$hdr"; fi
  printf 'x-cache: HIT\\r\\n\\r\\n' >> "$hdr"
fi
if [ -n "$out" ]; then cp "$SERVE/$path" "$out"; fi
report 200 "\${SERVE_EFFECTIVE:-$url}"
`;

// The read-back waits between attempts, which is the point of it and the one thing no test
// should spend real time on. The stub records what the loop asked to wait for, so the allowance
// is asserted on its argument rather than on the clock — and it moves a virtual clock, because
// the ceiling the loop now runs to is a wall clock: a sleep that bought no elapsed time would
// leave the bound untested and every probe count explained by the retry cap alone.
const SLEEP_STUB = `#!/bin/sh
echo "$*" >> "$SLEEPS"
case "$1" in
  ''|*[!0-9]*) exit 0 ;;
esac
printf '%s' "$(( $(cat "$CLOCK") + $1 ))" > "$CLOCK"
`;

// Only `+%s` is asked of the date, and only by the poll loop's ceiling. Anything else is a call
// this suite has not accounted for, and failing loudly is worth more than a plausible answer.
const DATE_STUB = `#!/bin/sh
case "\${1:-}" in
  +%s) cat "$CLOCK" ;;
  *) echo "unexpected date call: $*" >&2; exit 99 ;;
esac
`;

/**
 * A channel branch whose committed bytes live in `$COMMIT`, whose public address
 * answers from `$SERVE`, and whose ref exists while `ref` is left true.
 */
function harness(t, options = {}) {
  const { ref = true, seed = {}, serve = null, env = {}, defaults = false, mutate = null, ...rest } = options;
  const root = tempRootFor(t, "studio-channel-");
  const commit = path.join(root, "commit");
  const served = path.join(root, "serve");
  const upload = path.join(root, "upload");
  const dest = path.join(root, "dest");
  const calls = path.join(root, "calls");
  const sleeps = path.join(root, "waits");
  for (const where of [commit, served, upload, dest]) mkdirSync(where);
  writeFileSync(calls, "");
  writeFileSync(sleeps, "");
  const refFile = path.join(root, "branch-ref");
  if (ref) writeFileSync(refFile, "");
  const clock = path.join(root, "clock");
  writeFileSync(clock, "0");
  for (const [name, bytes] of Object.entries(seed)) writeFileSync(path.join(commit, name), bytes);
  for (const [name, bytes] of Object.entries(serve ?? seed)) writeFileSync(path.join(served, name), bytes);
  for (const [name, text] of [["gh", GH_STUB], ["curl", CURL_STUB], ["sleep", SLEEP_STUB], ["date", DATE_STUB]]) {
    const stub = path.join(root, name);
    writeFileSync(stub, text);
    chmodSync(stub, 0o755);
  }
  const ambient = { ...process.env };
  // Stripped before anything is set, so "no override" means no override here too.
  delete ambient.CHANNEL_VERIFY_TRIES;
  delete ambient.CHANNEL_VERIFY_WAIT;
  delete ambient.CHANNEL_VERIFY_MAX_WAIT;
  const full = {
    ...ambient,
    PATH: `${root}:${process.env.PATH}`,
    CALLS: calls,
    SLEEPS: sleeps,
    CLOCK: clock,
    COMMIT: commit,
    SERVE: served,
    REF: refFile,
    BRANCH,
    RAW_HOST,
    EMPTY_TREE,
    ROOT_COMMIT,
    GITHUB_REPOSITORY: REPO,
    CHANNEL_BRANCH: BRANCH,
    // The read-back retries; a failure-path test must not wait for the retries out. The
    // adaptive wait collapses with the ceiling, so the floor is all these runs ever ask for.
    ...(defaults ? {} : { CHANNEL_VERIFY_TRIES: "2", CHANNEL_VERIFY_WAIT: "0", CHANNEL_VERIFY_MAX_WAIT: "0" }),
    ...env,
    ...rest,
  };
  // `mutate` is how a pin below proves it is reading the transport and not its own hope: the run
  // executes a copy with one guard taken out, and an unrecognised rewrite is a mutation that
  // silently did not happen.
  let script = channelScript;
  if (mutate !== null) {
    const text = readFileSync(channelScript, "utf8");
    const next = mutate(text);
    assert.notEqual(next, text, "the mutation this run is built to prove did not apply");
    script = path.join(root, "channel-mutated.sh");
    writeFileSync(script, next);
  }
  const run = (args) =>
    spawnSync("bash", [script, ...args], { encoding: "utf8", env: full, cwd: path.dirname(dir) });
  return {
    run,
    upload,
    dest,
    calls: () => readFileSync(calls, "utf8"),
    waits: () => readFileSync(sleeps, "utf8").split(/\r?\n/).filter((line) => line !== ""),
    // The virtual seconds the run spent waiting, which is what the ceiling is measured against.
    seconds: () => Number(readFileSync(clock, "utf8")),
    // What is sitting in the directory publish read its documents out of. In the release
    // job that directory is dist/, which `gh release upload "$TAG" dist/*` globs, so a
    // scratch file left here by a failed attempt is one step from being a release asset.
    staged: () => readdirSync(upload).sort(),
    committed: (name = FILE) =>
      existsSync(path.join(commit, name)) ? readFileSync(path.join(commit, name), "utf8") : null,
    refExists: () => existsSync(refFile),
  };
}

const calls2lines = (calls) => calls.split("\n");
const hits = (calls, pattern) => calls2lines(calls).flatMap((line, i) => (pattern.test(line) ? [i] : []));

const PUT = (name = FILE) => new RegExp(`gh api --silent -X PUT repos/[^ ]*/contents/${name.replace(".", "\\.")}`);
const REF_POST = /gh api --silent -X POST repos\/[^ ]*\/git\/refs/;
const COMMITS_POST = /-X POST repos\/[^ ]*\/git\/commits/;
const TOKEN_READ = (name = FILE) => new RegExp(`gh api repos/[^ ]*/contents/${name.replace(".", "\\.")}\\?ref=`);
const PROBE = /^curl /;

/** Stage a document in the directory publish reads its files out of. */
function stage(setup, bytes = '{"version":"1.0.0-alpha.8"}\n', name = FILE) {
  writeFileSync(path.join(setup.upload, name), bytes);
  return name;
}

/**
 * The same directory as the shell under test names it. `pull`'s destination is guarded as an
 * absolute path, which is all a Linux runner ever hands it; a temp directory node created on
 * Windows arrives as `C:\…`, and a guard that refused that would be refusing a path that exists.
 */
const shPath = (where) =>
  where.replace(/\\/g, "/").replace(/^([A-Za-z]):/, (match, drive) => `/${drive.toLowerCase()}`);

test("url is the branch address a client is built with", (t) => {
  const setup = harness(t);
  const run = setup.run(["url", FILE]);
  assert.equal(run.status, 0, run.stderr);
  assert.equal(run.stdout.trim(), `${RAW_HOST}/${REPO}/${BRANCH}/${FILE}`);
  // A URL-only verb must not touch the API at all.
  assert.equal(setup.calls(), "");
});

test("exists reports a readable channel and names an absent one", (t) => {
  const readable = harness(t);
  assert.equal(readable.run(["exists"]).status, 0, "a channel whose ref answers was reported absent");
  // The probe is the ref endpoint and nothing else: existence is a property of the
  // branch, never of one document's path. `-i` is what makes the answer a status code
  // rather than a sentence, and `--silent` keeps the ref object itself out of the pipe.
  assert.match(readable.calls(), /^gh api -i --silent repos\/\S+\/git\/ref\/heads\/studio-update$/m);
  assert.equal(readable.calls().includes("contents"), false, "the name probe reached for the contents API, not just the ref");
  const missing = harness(t, { ref: false });
  const run = missing.run(["exists"]);
  assert.notEqual(run.status, 0, `this run was expected to stop and did not: ${run.stderr}`);
  assert.match(run.stderr, /channel branch studio-update does not exist yet/);
});

test("a fetch stops on a channel whose ref cannot be read", (t) => {
  const setup = harness(t, { ref: false });
  const run = setup.run(["fetch", setup.dest, FILE]);
  assert.equal(run.status, 0, "an absent branch is a channel with nothing on it yet");
  assert.equal(setup.calls().includes("contents"), false, "nothing is read path by path after a ref that is not there");
  // Genuinely absent is said out loud, so the empty directory has one explanation and it
  // is not "the API was down": that sentence is what a caller distinguishes a first run
  // from an outage by.
  assert.match(run.stderr, /the studio-update branch has no commit yet/);
});

// The hole this file exists for. The ref probe used to be `gh api --silent … >/dev/null
// 2>&1`, so every non-zero answer — 5xx, 401, a secondary rate limit, TLS — was the same
// "false" as a branch nobody had created, and `fetch` answered that with exit code 0 and
// an empty directory. `studio-versions-index.sh` read the empty file as a channel with no
// index yet and published a one-row index over the history, dropping its `withdrawn`
// list, on a run that went green. A ref that answered once and then refused to answer is
// the ordinary shape of a GitHub outage, so the probes here are ordered, not single.
test("a ref probe that stops answering is never read as a channel nobody created", (t) => {
  for (const [REF_FAIL_WITH, why] of [
    ["500", "the API is down"],
    ["403nf", "the token lost its access, and the body still says Not Found"],
    ["401", "the credentials were revoked"],
    ["down", "the request never reached the API, so there is no status to read"],
  ]) {
    const setup = harness(t, { REF_FAIL_ON: "2", REF_FAIL_WITH });
    assert.equal(setup.run(["exists"]).status, 0, `${why}: the first probe answered normally`);
    const run = setup.run(["fetch", setup.dest, FILE]);
    assert.notEqual(run.status, 0, `${why}: a probe that did not answer cannot exit 0`);
    assert.match(run.stderr, /::error::could not tell whether the studio-update branch exists/, why);
    // The sentence reserved for a branch that really is not there. Reporting it here is
    // how the merge downstream decides to start the index over.
    assert.doesNotMatch(run.stderr, /has no commit yet/, why);
    assert.doesNotMatch(run.stderr, /does not exist yet/, why);
    assert.equal(setup.calls().includes("contents"), false, `${why}: no path is read after a ref that went quiet`);
    assert.equal(existsSync(path.join(setup.dest, FILE)), false, why);
  }
});

test("a publish whose ref probe went quiet creates nothing and writes nothing", (t) => {
  // The same fold on the write side: `branch_exists || create_branch` would cut a branch
  // at an empty tree over a channel that exists but was not answering, and then commit a
  // single document to it.
  const setup = harness(t, { REF_FAIL_ON: "1", REF_FAIL_WITH: "500" });
  const name = stage(setup);
  const run = setup.run(["publish", setup.upload, name]);
  assert.notEqual(run.status, 0, `this run was expected to stop and did not: ${run.stderr}`);
  assert.match(run.stderr, /::error::could not tell whether the studio-update branch exists/);
  assert.equal(hits(setup.calls(), PUT()).length, 0, "nothing is committed onto a channel this run cannot read");
  assert.equal(hits(setup.calls(), REF_POST).length, 0, "no branch is cut over a ref that did not answer");
});

test("a create whose confirming probe went quiet is not reported as a lost race", (t) => {
  // The POST is refused, and the check that asks whether someone else won it gets no
  // answer. Saying "could not create the channel branch" over an outage would send the
  // operator to the wrong conclusion, so the probe's own error is what the run reports.
  const setup = harness(t, { ref: false, LOSE_RACE: "1", REF_FAIL_ON: "2", REF_FAIL_WITH: "500" });
  const name = stage(setup);
  const run = setup.run(["publish", setup.upload, name]);
  assert.notEqual(run.status, 0, `this run was expected to stop and did not: ${run.stderr}`);
  assert.match(run.stderr, /::error::could not tell whether the studio-update branch exists/);
  assert.doesNotMatch(run.stderr, /could not create the channel branch/);
});

test("fetch brings down the committed bytes of a path that exists", (t) => {
  const body = '{"version":"1.0.0-alpha.7"}\n';
  const setup = harness(t, { seed: { [FILE]: body } });
  const run = setup.run(["fetch", setup.dest, FILE]);
  assert.equal(run.status, 0, run.stderr);
  assert.equal(readFileSync(path.join(setup.dest, FILE), "utf8"), body);
});

test("a path the branch has never carried is absent, and absent is not an error", (t) => {
  // Measured on the real API: a 404 whose body says `Not Found` is this exact case — a
  // path with no committed bytes on a ref that reads fine. The first run of a channel
  // depends on reading it that way.
  const setup = harness(t, { seed: {} });
  const run = setup.run(["fetch", setup.dest, FILE]);
  assert.equal(run.status, 0, run.stderr);
  assert.equal(existsSync(path.join(setup.dest, FILE)), false, "a path the branch has never carried was written to the destination anyway");
  assert.match(setup.calls(), /contents\/latest\.json\?ref=studio-update/);
});

test("a contents read that fails outright is a broken pipeline, never an absent file", (t) => {
  for (const FAIL of ["sha", "ref"]) {
    const setup = harness(t, { FAIL });
    const run = setup.run(["fetch", setup.dest, FILE]);
    assert.notEqual(run.status, 0, FAIL);
    assert.match(run.stderr, /::error::/, FAIL);
    if (FAIL === "sha") assert.match(run.stderr, /could not read latest\.json from the studio-update branch/, FAIL);
    // A missing ref must not be read as a path that was never written: the retry-on-
    // absent shape would publish over a branch the script cannot actually see.
    if (FAIL === "ref") assert.match(run.stderr, /No commit found for the ref/, FAIL);
    assert.equal(setup.calls().includes("PUT"), false, `${FAIL}: nothing is written`);
    assert.equal(existsSync(path.join(setup.dest, FILE)), false, FAIL);
  }
});

// The same fold one layer down. The token read used to decide absence by matching the
// words `Not Found` in whatever the failed request printed, and GitHub, gh and anything
// sitting between them put those two words in responses that say nothing about the path:
// a 403 for a token that lost its access to the repository, an error page from a proxy on
// the way to a 5xx, a request that never got a response. Absence is read off the status
// line the API sent, and a status that is not 404 has no meaning here.
test("the words Not Found under a status that is not 404 do not mean an absent path", (t) => {
  for (const [FAIL, why] of [
    ["403nf", "a 403 whose message is Not Found, which is what a token that lost access looks like"],
    ["500nf", "a 500 whose body is not GitHub's at all"],
    ["down", "a request that never reached the API, so it carries no status"],
  ]) {
    const setup = harness(t, { seed: { [FILE]: '{"version":"1.0.0-alpha.7"}\n' }, FAIL });
    const run = setup.run(["fetch", setup.dest, FILE]);
    assert.notEqual(run.status, 0, `${why}: an unreadable token cannot fall through`);
    assert.match(run.stderr, /::error::could not read latest\.json from the studio-update branch/, why);
    // The classification asked the endpoint, and the answer it got is in the report.
    if (FAIL === "403nf") assert.match(run.stderr, /HTTP 403/, why);
    if (FAIL === "500nf") assert.match(run.stderr, /HTTP 500/, why);
    if (FAIL === "down") assert.match(run.stderr, /did not answer/, why);
    assert.equal(setup.calls().includes("PUT"), false, `${why}: nothing is written`);
    assert.equal(existsSync(path.join(setup.dest, FILE)), false, why);
  }
});

test("the classification of a failed read is asked of the API, not read out of prose", (t) => {
  // Only a 404 for this exact path is an absent document, and proving that needs the
  // second request to be visible in the log: a run that decided absence from the first
  // response's wording never asked what the status was.
  const setup = harness(t, { seed: { [FILE]: '{"version":"1.0.0-alpha.7"}\n' }, FAIL: "403nf" });
  const run = setup.run(["fetch", setup.dest, FILE]);
  assert.notEqual(run.status, 0, run.stderr);
  const asked = hits(setup.calls(), /gh api -i repos\/[^ ]*\/contents\/latest\.json\?ref=studio-update/);
  assert.equal(asked.length, 1, "the failed token read was never classified by its status line");
});

test("a 404 whose body names the missing ref is still the ref, not the path", (t) => {
  // The distinction predates the status-line read and is load-bearing: GitHub answers a
  // contents read of a ref that does not exist with `No commit found for the ref`, under
  // the same 404 an absent path uses. Both are 404, so the message is the only thing that
  // separates them, and reading the second as the first republishes over a branch the run
  // cannot actually see.
  const setup = harness(t, { FAIL: "ref" });
  const run = setup.run(["fetch", setup.dest, FILE]);
  assert.notEqual(run.status, 0, `this run was expected to stop and did not: ${run.stderr}`);
  assert.match(run.stderr, /the studio-update branch has no commit to read latest\.json from/);
  assert.doesNotMatch(run.stderr, /could not read latest\.json/, "the outage wording is not what a gone ref means");
});

test("a fetch whose body will not come down fails instead of skipping the file", (t) => {
  const setup = harness(t, { seed: { [FILE]: "{}\n" }, FAIL: "body" });
  const run = setup.run(["fetch", setup.dest, FILE]);
  assert.notEqual(run.status, 0, `this run was expected to stop and did not: ${run.stderr}`);
  assert.match(run.stderr, /latest\.json is committed on studio-update but could not be downloaded/);
});

test("the first publish cuts the channel at git's empty tree, with no trees request", (t) => {
  // The defect this file exists for: `POST git/trees` with `{"tree":[]}` is refused
  // (422 "Invalid tree info", measured), so a branch cut that way never happens and
  // the first publish of a repository dies on its own wording. The root commit is
  // built from the empty tree object directly.
  const setup = harness(t, { ref: false });
  const name = stage(setup);
  const run = setup.run(["publish", setup.upload, name]);
  assert.equal(run.status, 0, run.stderr);
  const calls = setup.calls();
  assert.doesNotMatch(calls, /git\/trees/, "the trees endpoint is not asked at all");
  assert.equal(hits(calls, COMMITS_POST).length, 1, `the publish did not make exactly one root commit: ${calls}`);
  assert.match(
    calls,
    new RegExp(`"tree":"${EMPTY_TREE}","message":"Studio update channel"`),
    "the root commit names the canonical empty tree",
  );
  assert.match(calls, REF_POST);
  assert.match(calls, new RegExp(`-f sha=${ROOT_COMMIT}`), "the ref is cut at the commit the API returned");
  assert.ok(setup.refExists(), "the create verb left nothing readable behind");
  assert.equal(setup.committed(), readFileSync(path.join(setup.upload, name), "utf8"));
});

test("a root commit the API refuses stops the publish before any ref is posted", (t) => {
  const setup = harness(t, { ref: false, FAIL_COMMITS: "1" });
  const name = stage(setup);
  const run = setup.run(["publish", setup.upload, name]);
  assert.notEqual(run.status, 0, `this run was expected to stop and did not: ${run.stderr}`);
  assert.match(run.stderr, /could not create the root commit for the studio-update branch/);
  assert.equal(hits(setup.calls(), REF_POST).length, 0, `a ref the API refused still posted a branch: ${setup.calls()}`);
  assert.equal(setup.refExists(), false, "a refused create left a ref this run created");
  assert.equal(hits(setup.calls(), PUT()).length, 0, `a refused create wrote a document anyway: ${setup.calls()}`);
});

test("a refused ref POST that left a readable branch is the race it claims to be", (t) => {
  const setup = harness(t, { ref: false, LOSE_RACE: "1" });
  const name = stage(setup);
  const run = setup.run(["publish", setup.upload, name]);
  assert.equal(run.status, 0, run.stderr);
  assert.match(setup.calls(), /-X POST repos\/[^ ]*\/git\/refs/);
  assert.equal(setup.committed(), readFileSync(path.join(setup.upload, name), "utf8"));
});

test("a ref POST that leaves nothing readable is still a failure", (t) => {
  const setup = harness(t, { ref: false, FAIL_REFS: "1" });
  const name = stage(setup);
  const run = setup.run(["publish", setup.upload, name]);
  assert.notEqual(run.status, 0, `this run was expected to stop and did not: ${run.stderr}`);
  assert.match(run.stderr, /could not create the channel branch studio-update/);
});

test("publish refuses an empty document instead of blanking the channel", (t) => {
  const setup = harness(t);
  writeFileSync(path.join(setup.upload, FILE), "");
  const run = setup.run(["publish", setup.upload, FILE]);
  assert.notEqual(run.status, 0, `this run was expected to stop and did not: ${run.stderr}`);
  assert.match(run.stderr, /refusing to publish an empty latest\.json/);
  assert.equal(hits(setup.calls(), PUT()).length, 0, `an empty document reached the channel: ${setup.calls()}`);
});

test("publish does not commit bytes the branch already carries", (t) => {
  const body = '{"version":"1.0.0-alpha.7"}\n';
  const setup = harness(t, { seed: { [FILE]: body } });
  writeFileSync(path.join(setup.upload, FILE), body);
  const run = setup.run(["publish", setup.upload, FILE]);
  assert.equal(run.status, 0, run.stderr);
  assert.match(run.stdout, /studio-update already carries these bytes for latest\.json/);
  assert.equal(hits(setup.calls(), PUT()).length, 0, `bytes the branch already carried were recommitted: ${setup.calls()}`);
});

// The transport writes two scratch files per document: the committed bytes it compares
// against, and the stderr of a refused PUT. In the release job the directory it publishes
// from is dist/, which `gh release upload "$TAG" dist/*` globs and the manifest script
// enumerates — so a scratch file left there by a failed attempt is a release asset, and
// a GitHub error body ships in place of a package. The steps happen to be ordered so the
// upload runs first today; that ordering is not a guarantee anyone would think to check,
// and the files belong in a temporary directory whatever the order.
test("a publish that fails leaves the directory it published from untouched", (t) => {
  for (const [name, options] of [
    ["a PUT the channel refuses", { FAIL_PUT: "1" }],
    ["a token read the API will not answer", { FAIL: "sha" }],
    ["a branch that vanished under a read", { FAIL: "ref" }],
  ]) {
    const setup = harness(t, options);
    const staged = stage(setup);
    const run = setup.run(["publish", setup.upload, staged]);
    assert.notEqual(run.status, 0, name);
    // Exactly the one document that was put there. Nothing named `.committed`, nothing
    // named `.gherr`, nothing else at all.
    assert.deepEqual(setup.staged(), [FILE], `${name}: scratch left in the asset directory`);
  }
});

test("a publish that succeeds leaves the directory it published from untouched too", (t) => {
  const setup = harness(t);
  const name = stage(setup);
  const run = setup.run(["publish", setup.upload, name]);
  assert.equal(run.status, 0, run.stderr);
  assert.deepEqual(setup.staged(), [FILE], `publish left something other than the document staged: ${setup.staged()}`);
});

test("a stale write token is re-read and the write lands on the retry", (t) => {
  // Another writer commits between our read and our PUT, so the first write is
  // refused; the retry has to start from the token the API returns now — the read the
  // command-substitution shape made impossible to trust.
  const setup = harness(t, { seed: { [FILE]: '{"a":1}\n' }, CONCURRENT: "1" });
  const body = '{"version":"1.0.0-alpha.8"}\n';
  writeFileSync(path.join(setup.upload, FILE), body);
  const run = setup.run(["publish", setup.upload, FILE]);
  assert.equal(run.status, 0, run.stderr);
  const calls = setup.calls();
  assert.equal(hits(calls, PUT()).length, 2, `the stale write was not retried: ${calls}`);
  assert.equal(hits(calls, /refusal: Update is not a fast forward/).length, 1, `the refusal was never seen by the retry loop: ${calls}`);
  assert.equal(setup.committed(), body, "the branch does not hold the body the publish reported");
  assert.ok(
    hits(calls, TOKEN_READ()).length >= 2,
    "the retry reads the token again instead of reusing the stale one",
  );
});

test("a write the channel never accepts is reported as a refusal after the retries", (t) => {
  const setup = harness(t, { FAIL_PUT: "1" });
  const name = stage(setup);
  const run = setup.run(["publish", setup.upload, name]);
  assert.notEqual(run.status, 0, `this run was expected to stop and did not: ${run.stderr}`);
  assert.match(run.stderr, /upload of latest\.json to studio-update was refused/);
  assert.equal(hits(setup.calls(), PUT()).length, 3, `the write was not attempted the declared number of times: ${setup.calls()}`);
  assert.doesNotMatch(run.stderr, /could not read latest\.json/);
});

test("verify asks the address a client asks, and reads the headers that decide the wait", (t) => {
  const body = '{"version":"1.0.0-alpha.7"}\n';
  const setup = harness(t, { seed: { [FILE]: body } });
  writeFileSync(path.join(setup.upload, FILE), body);
  const run = setup.run(["verify", FILE, path.join(setup.upload, FILE)]);
  assert.equal(run.status, 0, run.stderr);
  assert.match(run.stdout, /studio-update serves latest\.json as written/);
  // The probe still carries a per-attempt query string, and it still asks for the response
  // headers: not because the query defeats the cache — measured, it does not, because raw's
  // key is the path — but because the bust is what keeps a never-fetched path answering for
  // itself, and the headers are the only place the real length of the wait is written down.
  assert.match(setup.calls(), /curl -sS --proto =https --max-redirs 0 --max-time \d+ -D \S+ -o \S+ -w %\{http_code\} %\{url_effective\} \S+\/latest\.json\?cb=\S+(?=\r?\n)/);
  // Not one probe follows a redirect: the body a read attests to has to be a body the guarded
  // address served, and measured 2026-12-18 a channel path never needs the hop.
  assert.doesNotMatch(setup.calls(), /curl [^\n]*(?:\s|^)-L/, "a channel probe asks curl to follow redirects");
  // One probe answered with the committed bytes, so no wait was needed at all: the fast path
  // of a cold address is a single request, exactly as it was before.
  assert.equal(hits(setup.calls(), PROBE).length, 1, `the cold path was probed more than once: ${setup.calls()}`);
  assert.deepEqual(setup.waits(), [], "a document that matched on the first probe still waited");
});

test("verify fails when the published bytes are not the bytes served", (t) => {
  const setup = harness(t, { seed: { [FILE]: '{"version":"1.0.0-alpha.6"}\n' } });
  const name = stage(setup);
  const run = setup.run(["verify", name, path.join(setup.upload, name)]);
  assert.notEqual(run.status, 0, `this run was expected to stop and did not: ${run.stderr}`);
  assert.match(
    run.stderr,
    /latest\.json was published to studio-update but https:\/\/raw\.githubusercontent\.com\/\S+\/latest\.json does not serve it/,
  );
  // The failure names what the address actually answered, because "does not serve it" cannot
  // be acted on from the log: HTTP 404 and HTTP 200-with-somebody-else are different work.
  assert.match(run.stderr, /after 2 probes the last answered HTTP 200/);
  // The retries are the lag allowance; the failure is reported once they run out.
  assert.equal(hits(setup.calls(), /curl /).length, 2, `a read that never answers did not use its whole allowance: ${setup.calls()}`);
});

test("verify fails when the address serves nothing at all", (t) => {
  const setup = harness(t, { seed: {}, serve: {} });
  const name = stage(setup);
  const run = setup.run(["verify", name, path.join(setup.upload, name)]);
  assert.notEqual(run.status, 0, `this run was expected to stop and did not: ${run.stderr}`);
  assert.match(run.stderr, /does not serve it/);
  // A 404 answers with no freshness to wait out, so every gap is the floor and none of them
  // is a TTL: the budget is spent asking, not sleeping on a header that was never sent.
  assert.match(run.stderr, /HTTP 404/);
  assert.deepEqual(setup.waits(), ["0"], `the mismatch was not waited out on the advertised freshness: ${setup.waits()}`);
});

// A probe that cannot be completed at all is a third case, and it used to be indistinguishable
// from a mismatch. It is not: an address that never answers is a transport failure, and saying
// so is what stops an operator reading a network fault as a channel that holds the wrong file.
test("an address that never answers is reported apart from one that answers wrongly", (t) => {
  const setup = harness(t, { seed: { [FILE]: '{"a":1}\n' }, SERVE_DOWN: "1" });
  const name = stage(setup);
  const run = setup.run(["verify", name, path.join(setup.upload, name)]);
  assert.notEqual(run.status, 0, `this run was expected to stop and did not: ${run.stderr}`);
  assert.match(run.stderr, /does not serve it: 2 probes, none of them answered/);
  assert.doesNotMatch(run.stderr, /HTTP /);
});

// Every other verify test overrides the retry knobs, so the values a release actually runs on
// are never executed: the loop could collapse to one immediate probe against an address that is
// eventually consistent, and the whole suite would stay green. Here they are stripped from the
// environment, and the budget is read off the transport's own behavior — how many times it
// asked, and what it waited for — against the defaults the script declares.
//
// The number the budget has to clear is not this file's opinion. Measured 2026-12-18 on
// 1012905/DeepSeek-Reasonix-rs/studio-update-dryrun: a document rewritten through the contents
// API at 12:20:22 was still not served by the public address at 12:23:34, and was served at
// 12:24:24 — between 236 and 248 seconds of lag, every one of 24 unique `?cb=` probes answered
// `X-Cache: HIT` from the pre-write copy, with `Cache-Control: max-age=300` on each.
const RAW_MAX_AGE = 300;
const OBSERVED_LAG = 248;

test("verify runs the retry budget the transport ships with", (t) => {
  const declared = (knob) => {
    const found = readFileSync(channelScript, "utf8").match(new RegExp(`${knob}:-(\\d+)\\}`));
    assert.ok(found, `${knob} is no longer defaulted by a numeric fallback in one assignment`);
    return Number(found[1]);
  };
  const tries = declared("CHANNEL_VERIFY_TRIES");
  const wait = declared("CHANNEL_VERIFY_WAIT");
  const ceiling = declared("CHANNEL_VERIFY_MAX_WAIT");
  assert.ok(tries > 1, `the shipped allowance is ${tries} probe, which is not an allowance`);
  assert.ok(wait > 0, `the shipped propagation allowance is ${wait}s, which is no wait at all`);
  assert.ok(ceiling >= wait, `the ceiling ${ceiling}s is below the floor ${wait}s, so the clamp never holds`);

  // The ceiling is the budget, and it has to clear the freshness on its own: a probe count cannot
  // promise anything about elapsed time when the edge advertises a short one. Collapsing the
  // defaults back under the measured lag is what these two assertions are for, and they are the
  // assertions the shipped 12 x 5s transport failed against the real network.
  assert.ok(
    ceiling >= RAW_MAX_AGE,
    `the read-back ceiling is ${ceiling}s, under the ${RAW_MAX_AGE}s raw advertises for these documents`,
  );
  assert.ok(
    ceiling >= OBSERVED_LAG,
    `the read-back ceiling is ${ceiling}s, under the ${OBSERVED_LAG}s of lag measured on the live channel`,
  );
  // The retry cap is the backstop, so it must never be what stops a budgeted read first.
  assert.ok(
    Math.floor(ceiling / wait) + 1 <= tries,
    `CHANNEL_VERIFY_TRIES=${tries} stops the loop after ${tries * wait}s, inside the ${ceiling}s ceiling it is supposed to bound`,
  );

  // The address lags and then catches up with the committed bytes, which is the ordinary
  // shape of a read taken moments after a contents-API write.
  const late = harness(t, {
    seed: { [FILE]: '{"version":"1.0.0-alpha.8"}\n' },
    serve: { [FILE]: '{"version":"1.0.0-alpha.6"}\n' },
    SERVE_LATE: "3",
    defaults: true,
  });
  const name = stage(late, '{"version":"1.0.0-alpha.8"}\n');
  const caught = late.run(["verify", name, path.join(late.upload, name)]);
  assert.equal(caught.status, 0, `a channel that caught up on request 3 was read as a failure: ${caught.stderr}`);
  assert.equal(hits(late.calls(), PROBE).length, 3, "a single probe was accepted as the read-back");
  // The waits are the measured behaviour, in order: a stale answer is argued with by waiting out
  // the freshness it advertised, and a second stale answer is argued with again — capped by the
  // time left under the ceiling, which is what keeps two adaptive waits from costing an hour.
  assert.deepEqual(late.waits(), [String(RAW_MAX_AGE), String(ceiling - RAW_MAX_AGE)],
    "the read-back did not wait out the TTL the stale response advertised, twice over");
  assert.ok(late.seconds() <= ceiling, `the read waited ${late.seconds()}s, past its ${ceiling}s ceiling`);

  // The exhaustion is the declared ceiling spent at the floor, and the retry cap is what stops it
  // here: a loop that kept the same exit code but stopped asking twice, or asked twice back to
  // back, fails here rather than on the next release's timing.
  const stale = harness(t, { seed: {}, serve: {}, defaults: true });
  const missing = stage(stale);
  const never = stale.run(["verify", missing, path.join(stale.upload, missing)]);
  assert.notEqual(never.status, 0, `this run was expected to stop and did not: ${never.stderr}`);
  assert.match(never.stderr, /does not serve it/);
  assert.equal(hits(stale.calls(), PROBE).length, tries, "verify did not spend the budget it declares");
  // Nothing was ever served, so there was no TTL to wait out and every gap is the floor —
  // and the last probe is not followed by a sleep, which the old loop spent for nothing.
  assert.deepEqual(stale.waits(), Array.from({ length: tries - 1 }, () => String(wait)), `the stale answers did not each buy a wait: ${stale.waits()}`);
  assert.equal(never.stderr.match(/after (\d+) probes the last answered HTTP 404/)[1], String(tries),
    "the failure does not say how many probes it spent");

  // An allowance of one is a legitimate drill against a mirror, so it is not refused — but a
  // release that runs it silently has no propagation allowance left, and says so.
  const once = harness(t, { seed: {}, serve: {}, defaults: true, CHANNEL_VERIFY_TRIES: "1" });
  const collapsed = stage(once);
  const single = once.run(["verify", collapsed, path.join(once.upload, collapsed)]);
  assert.notEqual(single.status, 0, `this run was expected to stop and did not: ${single.stderr}`);
  assert.equal(hits(once.calls(), PROBE).length, 1, `a single-probe budget made more than one request: ${once.calls()}`);
  assert.deepEqual(once.waits(), [], "a single probe was still followed by a sleep nobody would use");
  assert.match(
    single.stderr,
    /::warning::CHANNEL_VERIFY_TRIES=1/,
    "a single-probe allowance reaches a release without being named",
  );
  const full = harness(t, { seed: {}, serve: {}, defaults: true });
  assert.doesNotMatch(full.run(["verify", stage(full), path.join(full.upload, FILE)]).stderr, /::warning::CHANNEL_VERIFY_TRIES/);
});

// A budget that is a number rather than an allowance is the release-blocking shape of this bug.
// The ceiling is what a stale entry is argued with, so a shipped default under the advertised
// max-age is named out loud, on every read, rather than discovered when a release goes red.
test("a read-back allowance shorter than the advertised freshness is named", (t) => {
  const short = harness(t, { seed: {}, serve: {}, CHANNEL_VERIFY_TRIES: "3", CHANNEL_VERIFY_WAIT: "1", CHANNEL_VERIFY_MAX_WAIT: "2" });
  const name = stage(short);
  const run = short.run(["verify", name, path.join(short.upload, name)]);
  assert.notEqual(run.status, 0, "the channel is still not read back");
  assert.match(
    run.stderr,
    /::warning::the channel read-back allows \d+s, under the 300s raw\.githubusercontent\.com advertises/,
  );
  // The shipped defaults do not warn, because they cover it.
  const shipped = harness(t, { seed: {}, serve: {}, defaults: true });
  assert.doesNotMatch(shipped.run(["verify", stage(shipped), path.join(shipped.upload, FILE)]).stderr, /under the 300s/);
});

// The whole point of reading the response headers: the wait is the freshness the edge actually
// advertised, not a constant this repository hopes for. A different TTL must produce a
// different sleep, and `Age` must shorten it, or the loop is not adaptive and the comment in the
// transport is the one that lies.
test("the wait is the freshness the response advertises, not a fixed sleep", (t) => {
  const staleWaits = (extra) => {
    const setup = harness(t, {
      seed: { [FILE]: '{"version":"1.0.0-alpha.8"}\n' },
      serve: { [FILE]: '{"version":"1.0.0-alpha.6"}\n' },
      CHANNEL_VERIFY_TRIES: "6",
      CHANNEL_VERIFY_WAIT: "1",
      CHANNEL_VERIFY_MAX_WAIT: "600",
      ...extra,
    });
    const name = stage(setup, '{"version":"1.0.0-alpha.8"}\n');
    const run = setup.run(["verify", name, path.join(setup.upload, name)]);
    assert.notEqual(run.status, 0, "a channel that never caught up was read as a success");
    return { waits: setup.waits(), seconds: setup.seconds(), probes: hits(setup.calls(), PROBE).length };
  };
  // A stale answer buys the wait it advertises, and so does the next one: the entry can be
  // re-created mid-window, and a read that only ever waits once stops outside the flip.
  assert.deepEqual(staleWaits({ SERVE_MAXAGE: "120" }).waits, ["120", "120", "120", "120", "120"],
    "a 120s entry was not waited out for 120s, on every stale answer");
  // Age is how long the edge has already held the copy, so the wait is what is left of it.
  assert.deepEqual(staleWaits({ SERVE_MAXAGE: "120", SERVE_AGE: "45" }).waits, ["75", "75", "75", "75", "75"],
    "the response's Age was ignored, so the loop waits for a window that has mostly passed");
  // A ceiling is a ceiling: an absurd advertisement cannot buy an unbounded sleep, and the
  // total waited never passes it.
  const absurd = staleWaits({ SERVE_MAXAGE: "99999" });
  assert.deepEqual(absurd.waits, ["600"], "the advertised freshness overran CHANNEL_VERIFY_MAX_WAIT");
  assert.ok(absurd.seconds <= 600, `the read slept a total of ${absurd.seconds}s against a 600s ceiling`);
  // A window shorter than the floor is not a reason to sleep less than the floor.
  assert.deepEqual(staleWaits({ SERVE_MAXAGE: "0" }).waits, ["1", "1", "1", "1", "1"],
    "max-age=0 bought a sleep shorter than the floor");
});

// The clamp above is a bound, and a bound that bites in silence is the release-blocking shape of
// it: an edge holding the entry longer than CHANNEL_VERIFY_MAX_WAIT is waited out only as far as
// the ceiling goes, so the flip lands outside the window and every release on that path reads red
// against a channel that is fine. Kept a warning rather than a refusal, because the read-back
// still usually succeeds and a false green is worse than a slow one.
test("a clamp that bites on an over-long advertisement is said out loud", (t) => {
  const stale = (maxAge, ceiling, extra = {}) => {
    const setup = harness(t, {
      seed: { [FILE]: '{"version":"1.0.0-alpha.8"}\n' },
      serve: { [FILE]: '{"version":"1.0.0-alpha.6"}\n' },
      CHANNEL_VERIFY_TRIES: "6",
      CHANNEL_VERIFY_WAIT: "1",
      CHANNEL_VERIFY_MAX_WAIT: String(ceiling),
      SERVE_MAXAGE: String(maxAge),
      ...extra,
    });
    const name = stage(setup, '{"version":"1.0.0-alpha.8"}\n');
    return { run: setup.run(["verify", name, path.join(setup.upload, name)]), setup };
  };
  const over = stale(99999, 600);
  assert.notEqual(over.run.status, 0, "a channel that never caught up was read as a success");
  assert.match(over.run.stderr, /::warning::.*advertises 99999s of freshness, over the CHANNEL_VERIFY_MAX_WAIT=600s/,
    "the read clamped an advertisement longer than its ceiling and said nothing about it");
  assert.match(over.run.stderr, /raise that ceiling/,
    "the clamp is named without the knob that would lift it");
  assert.equal(over.run.stderr.split(/\r?\n/).filter((line) => /of freshness, over the/.test(line)).length, 1,
    "the clamp is printed once per stale probe, so the log buries it");
  // An advertisement the ceiling already covers is not a clamp, and must not read as one.
  assert.doesNotMatch(stale(120, 600).run.stderr, /of freshness, over the/,
    "a freshness inside the ceiling is reported as though the wait were short");
  // Non-vacuity: guard the sentence out of the transport and the run above goes quiet, which is
  // exactly the state this test exists to refuse.
  const quiet = stale(99999, 600, { mutate: (text) => text.replace('[ "$clamped" = 0 ]', '[ "0" = 1 ]') });
  assert.doesNotMatch(quiet.run.stderr, /of freshness, over the/,
    "this run's mutation did not silence the warning, so the pin above is not reading the transport");
  assert.deepEqual(quiet.setup.waits(), ["600"], "silencing the warning changed what the loop waited, so the mutation reached the clamp itself");
});

// The false red this loop used to guarantee. An edge that advertises `max-age=1` — a misconfigured
// mirror, a shared cache that trims the freshness — makes every adaptive wait collapse to the
// floor, so a budget expressed as a probe count expires long before the 300s entry it is waiting
// on: 12 probes at a 5s floor is 55 seconds, and the release goes red while the edge still holds
// the pre-write body. The wall clock is what has to outlast the entry.
test("a short advertised freshness does not expire the read budget early", (t) => {
  const setup = harness(t, {
    seed: { [FILE]: '{"version":"1.0.0-alpha.8"}\n' },
    serve: { [FILE]: '{"version":"1.0.0-alpha.6"}\n' },
    SERVE_MAXAGE: "1",
    defaults: true,
  });
  const name = stage(setup, '{"version":"1.0.0-alpha.8"}\n');
  const run = setup.run(["verify", name, path.join(setup.upload, name)]);
  assert.notEqual(run.status, 0, "a channel that never caught up was read as a success");
  assert.ok(setup.seconds() >= OBSERVED_LAG,
    `the read gave up after ${setup.seconds()}s, inside the ${OBSERVED_LAG}s of lag measured on the live channel`);
  assert.deepEqual(setup.waits(), Array.from({ length: hits(setup.calls(), PROBE).length - 1 }, () => "5"),
    "a stale answer under a short advertisement waited for something other than the floor");
});

// Two proxies in one chain answer with two `Cache-Control` lines, and the longer advertisement is
// the one that decides how long the body can stay: reading the last line let the friendliest cache
// in the path set the schedule.
test("the longest advertisement across the response's Cache-Control lines is the one waited", (t) => {
  const waited = (extra) => {
    const setup = harness(t, {
      seed: { [FILE]: '{"version":"1.0.0-alpha.8"}\n' },
      serve: { [FILE]: '{"version":"1.0.0-alpha.6"}\n' },
      CHANNEL_VERIFY_TRIES: "2",
      CHANNEL_VERIFY_WAIT: "1",
      CHANNEL_VERIFY_MAX_WAIT: "600",
      ...extra,
    });
    const name = stage(setup, '{"version":"1.0.0-alpha.8"}\n');
    setup.run(["verify", name, path.join(setup.upload, name)]);
    return setup.waits();
  };
  assert.deepEqual(waited({ SERVE_MAXAGE: "1", SERVE_MAXAGE_EXTRA: "max-age=300" }), ["300"],
    "the last Cache-Control line set the wait, not the longest one");
  assert.deepEqual(waited({ SERVE_MAXAGE: "300", SERVE_MAXAGE_EXTRA: "max-age=1" }), ["300"],
    "a shorter second advertisement shortened the wait");
});


// `pull` and `absent` exist so the release job's self-check asks the transport to read the
// channel instead of keeping its own copy of the cache behaviour. They are the same probe
// `verify` runs, and they share its failure rule: a read that cannot be completed stops the
// caller, and it is never downgraded to a note.
test("pull keeps the body the address serves, and only accepts the bytes it was given", (t) => {
  const body = '{"version":"1.0.0-alpha.8"}\n';
  const setup = harness(t, { seed: { [FILE]: body } });
  const address = `${RAW_HOST}/${REPO}/${BRANCH}/${FILE}`;
  const kept = path.join(setup.dest, "fetched.json");
  const dest = shPath(kept);
  const expected = path.join(setup.upload, FILE);
  writeFileSync(expected, body);
  const run = setup.run(["pull", address, dest, expected]);
  assert.equal(run.status, 0, run.stderr);
  // The whole reason the step cannot just use `verify`: the bytes stay where they can be
  // validated, instead of being compared and thrown away.
  assert.equal(readFileSync(kept, "utf8"), body);
  assert.match(setup.calls(), /curl -sS --proto =https --max-redirs 0 --max-time \d+ -D \S+ -o \S+ -w %\{http_code\} %\{url_effective\} \S+\?cb=\S+(?=\r?\n)/);
});

test("pull refuses a body that is not the published one, and names the status it saw", (t) => {
  const setup = harness(t, { seed: { [FILE]: '{"version":"1.0.0-alpha-6-old"}\n' } });
  const address = `${RAW_HOST}/${REPO}/${BRANCH}/${FILE}`;
  const dest = shPath(path.join(setup.dest, "fetched.json"));
  const expected = path.join(setup.upload, FILE);
  writeFileSync(expected, '{"version":"1.0.0-alpha.8"}\n');
  const run = setup.run(["pull", address, dest, expected]);
  assert.notEqual(run.status, 0, `a body that is not the published one was accepted: ${run.stderr}`);
  assert.match(run.stderr, /::error::https:\/\/raw\.githubusercontent\.com\/\S+ answers HTTP 200, which is not the document this run published/);
});

// The mode `pull` used to have without one: an expected file that was optional is a probe that
// accepts any non-empty 200, which is precisely a stale-but-shape-valid rollback index — a re-run,
// a concurrent publish, or a `withdrawn` field that moved. A caller cannot be taught the stronger
// rule by leaving an argument out, so there is no argument to leave out.
test("pull has no mode that accepts whatever the address happens to serve", (t) => {
  const setup = harness(t, { seed: { [FILE]: '{"schemaVersion":1,"versions":[]}\n' } });
  const address = `${RAW_HOST}/${REPO}/${BRANCH}/${FILE}`;
  const kept = path.join(setup.dest, "fetched.json");
  const dest = shPath(kept);
  const three = setup.run(["pull", address, dest]);
  assert.notEqual(three.status, 0, `pull accepted three operands, which is the accept-anything read: ${three.stderr}`);
  assert.match(three.stderr, /usage: \S+ pull <url> <dest> <expected-file>/);
  // Refused before the network, so a caller cannot get a green out of a probe that ran: nothing was
  // written to the destination either.
  assert.equal(setup.calls(), "");
  assert.equal(existsSync(kept), false, "a refused pull left the body it refused to attest to on disk");

  // And the same stale body is refused when the expected file is there but holds the published
  // bytes: the shape is valid, the body is not this release's.
  writeFileSync(path.join(setup.upload, FILE), '{"schemaVersion":1,"versions":[{"version":"1.0.0-alpha.8"}]}\n');
  const four = setup.run(["pull", address, dest, path.join(setup.upload, FILE)]);
  assert.notEqual(four.status, 0, `pull accepted four operands, which is not its arity: ${four.stderr}`);
  assert.match(four.stderr, /answers HTTP 200, which is not the document this run published/);
});

// The reason the transport holds the byte rule at all: a body that arrives from somewhere the
// address guard never looked at is not an answer about this channel.
test("a redirect is refused rather than followed to another address", (t) => {
  const address = `${RAW_HOST}/${REPO}/${BRANCH}/${FILE}`;
  const hop = harness(t, {
    seed: { [FILE]: '{"version":"1.0.0-alpha.8"}\n' },
    SERVE_REDIRECT: "301",
    SERVE_LOCATION: "https://other.example/studio-update/latest.json",
  });
  const expected = path.join(hop.upload, FILE);
  writeFileSync(expected, '{"version":"1.0.0-alpha.8"}\n');
  const moved = hop.run(["pull", address, shPath(path.join(hop.dest, "x.json")), expected]);
  assert.notEqual(moved.status, 0, "a 301 was accepted as the channel serving its document");
  assert.match(moved.stderr, /answers HTTP 301, which is not the document this run published/);

  // The other half: a probe that reports a body while curl says it arrived at some other address.
  const elsewhere = harness(t, {
    seed: { [FILE]: '{"version":"1.0.0-alpha.8"}\n' },
    SERVE_EFFECTIVE: `https://mirror.example/${REPO}/${BRANCH}/${FILE}`,
  });
  const want = path.join(elsewhere.upload, FILE);
  writeFileSync(want, '{"version":"1.0.0-alpha.8"}\n');
  const answered = elsewhere.run(["pull", address, shPath(path.join(elsewhere.dest, "x.json")), want]);
  assert.notEqual(answered.status, 0, `an answer from off the branch was attested to: ${answered.stderr}`);
  assert.match(answered.stderr, /is not an address on the studio-update branch/);
});

// The reason the step kept two failure codes rather than one: an address that answers nothing
// and an address that answers the wrong thing are different work, and a self-check that blurs
// them sends the operator to the CDN when the branch is what moved.
test("pull distinguishes an address that never answered from one that answered otherwise", (t) => {
  const address = `${RAW_HOST}/${REPO}/${BRANCH}/${FILE}`;
  const down = harness(t, { seed: { [FILE]: "{}\n" }, SERVE_DOWN: "1" });
  const expected = path.join(down.upload, FILE);
  writeFileSync(expected, "{}\n");
  const unreachable = down.run(["pull", address, shPath(path.join(down.dest, "x")), expected]);
  assert.notEqual(unreachable.status, 0, `an address that never answered was reported as a byte mismatch: ${unreachable.stderr}`);
  assert.match(unreachable.stderr, /was asked 2 times and never answered at all/);

  // An empty body is not a document, whatever the status said.
  const blank = harness(t, { seed: { [FILE]: "" } });
  const empty = blank.run(["pull", address, shPath(path.join(blank.dest, "x")), expected]);
  assert.notEqual(empty.status, 0, `an empty body was accepted as a served document: ${empty.stderr}`);
  assert.match(empty.stderr, /answers HTTP /);
});

test("absent passes only on a 404 and stops on anything else", (t) => {
  const legacy = `${RAW_HOST}/${REPO}/${BRANCH}/versions.json`;
  const gone = harness(t, { seed: { [FILE]: "{}\n" } });
  assert.equal(gone.run(["absent", legacy]).status, 0, gone.stderr);
  assert.match(gone.calls(), /curl -sS --proto =https --max-redirs 0 [^\n]*\/versions\.json\?cb=/, "the 404 probe is not cache-busted");

  for (const [name, options] of [
    ["a body served under the retired name", { seed: { "versions.json": "{}\n" } }],
    ["an address that never answers", { seed: {}, SERVE_DOWN: "1" }],
  ]) {
    const setup = harness(t, options);
    const run = setup.run(["absent", `${RAW_HOST}/${REPO}/${BRANCH}/versions.json`]);
    assert.notEqual(run.status, 0, name);
    assert.match(run.stderr, /::error::/, name);
    if (name.startsWith("a body")) {
      assert.match(run.stderr, /answers HTTP 200 where only a 404 is acceptable/, name);
    } else {
      assert.match(run.stderr, /never answered, so its absence cannot be confirmed/, name);
    }
  }
});

// These two verbs take an address rather than a file name, because the caller needs the same
// string it compares against the address compiled into the client. That is only safe if the
// address is still this channel's: otherwise the release attests to bytes on some other path,
// which is the exact failure the host guard at the top of the script refuses for RAW_HOST.
test("pull and absent refuse an address that is not on the channel branch", (t) => {
  for (const argv of [
    ["pull", `${RAW_HOST}/${REPO}/main/latest.json`, "/tmp/out/x", "expected"],
    ["pull", "https://mirror.example/1012905/DeepSeek-Reasonix-rs/studio-update/latest.json", "/tmp/out/x", "expected"],
    ["absent", `${RAW_HOST}/${REPO}/studio-update/../studio-update/versions.json`],
    ["absent", `${RAW_HOST}/${REPO}/main/versions.json`],
    ["absent", `${RAW_HOST}/studio-update/versions.json`],
  ]) {
    const setup = harness(t);
    const run = setup.run(argv);
    assert.notEqual(run.status, 0, argv.join(" "));
    assert.match(run.stderr, /is not an address on the studio-update branch/, argv.join(" "));
    // Rejected before the network: no probe was made, so nothing was attested to.
    assert.equal(setup.calls(), "", `${argv.join(" ")}: an off-channel address still reached curl`);
  }
});

// An expected file that is missing or empty cannot be honoured: byte-comparing against nothing
// would accept any body, which is the weaker rule the release step used to run.
test("pull refuses an expected file that holds no bytes", (t) => {
  const setup = harness(t, { seed: { [FILE]: "{}\n" } });
  const address = `${RAW_HOST}/${REPO}/${BRANCH}/${FILE}`;
  const missing = path.join(setup.upload, "not-staged.json");
  const run = setup.run(["pull", address, shPath(path.join(setup.dest, "x")), missing]);
  assert.notEqual(run.status, 0, `a serve probe with no bytes to compare against ran anyway: ${run.stderr}`);
  assert.match(run.stderr, /the bytes \S+ is expected to serve, \S+not-staged\.json, are not there or are empty/);
  assert.equal(setup.calls(), "");
});

// `pull` writes where it is told to, in a job whose environment carries a write token. The
// operands are not a threat model — the callers are our own workflows — but a mistyped `-o` must
// not reach curl as an option, and a bare name must not become a file in whatever directory the
// step happened to start in.
test("pull refuses a destination it was not given as a path it controls", (t) => {
  const address = `${RAW_HOST}/${REPO}/${BRANCH}/${FILE}`;
  const setup = harness(t, { seed: { [FILE]: "{}\n" } });
  const expected = path.join(setup.upload, FILE);
  writeFileSync(expected, "{}\n");
  for (const [dest, why] of [
    ["-f", "is not a path, it is an option"],
    ["--output=/etc/x", "is not a path, it is an option"],
    ["/tmp/../etc/x", "carries a dot segment"],
    ["relative/out.json", "must be an absolute path"],
    ["/tmp/does-not-exist-dir/out.json", "not inside a directory that exists"],
  ]) {
    const run = setup.run(["pull", address, dest, expected]);
    assert.notEqual(run.status, 0, dest);
    assert.match(run.stderr, new RegExp(why), dest);
  }
  assert.equal(setup.calls(), "", "a refused destination still reached the network");
  const also = harness(t, { seed: { [FILE]: "{}\n" } });
  const badExpected = path.join(also.upload, FILE);
  writeFileSync(badExpected, "{}\n");
  const traversal = also.run(["pull", address, shPath(path.join(also.dest, "x")), "/tmp/../etc/passwd"]);
  assert.notEqual(traversal.status, 0, `a destination carrying a dot segment was written through: ${traversal.stderr}`);
  assert.match(traversal.stderr, /carries a dot segment/);
});

// The address guard reasons about the path a request ends up at. Measured 2026-12-18:
// `…/studio-update/%2e%2e/main/README.md` answers 200 with `main`'s README while
// `…/studio-update/../../main/README.md` never gets there — curl collapses the encoded form on
// the way out, so a guard written against a literal `..` lets an off-channel document be attested
// to as a channel one. The fix is not to decode and re-guess: no channel document has ever needed
// a percent sign, a second segment, or a leading dot.
test("an encoded or multi-segment path is never a channel address", (t) => {
  const root = `${RAW_HOST}/${REPO}/${BRANCH}`;
  for (const argv of [
    ["pull", `${root}/%2e%2e/%2e%2e/main/x.sh`, "/tmp/out/x", "expected"],
    ["pull", `${root}/%2E%2E/%2E%2E/main/x.sh`, "/tmp/out/x", "expected"],
    ["pull", `${root}/x%2f..%2f..%2fmain/x`, "/tmp/out/x", "expected"],
    ["pull", `${root}/studio-versions.json%00`, "/tmp/out/x", "expected"],
    ["pull", `${root}/a/b/latest.json`, "/tmp/out/x", "expected"],
    ["pull", `${root}/.hidden`, "/tmp/out/x", "expected"],
    ["absent", `${root}/%2e%2e/main/versions.json`],
    ["absent", `${root}/studio-versions.json/versions.json`],
  ]) {
    const setup = harness(t);
    const run = setup.run(argv);
    assert.notEqual(run.status, 0, argv.join(" "));
    assert.match(run.stderr, /is not an address on the studio-update branch/, argv.join(" "));
    assert.equal(setup.calls(), "", `${argv.join(" ")}: an off-channel address still reached curl`);
  }
});

// The address is not the only way in: `verify` composes its own from a file name, and an
// unguarded one turns the read-back into a probe of `../main/x` — attesting to a document the
// channel does not hold, on the same reasoning the caller-supplied addresses are stopped for.
test("verify refuses a document name that is not one channel segment", (t) => {
  const setup = harness(t, { seed: { [FILE]: "{}\n" } });
  const local = path.join(setup.upload, FILE);
  writeFileSync(local, "{}\n");
  for (const file of ["../main/x", "../../etc/passwd", "a/b.json", "latest%2e%2ejson", "-x.json", "%2e%2e.json", ""]) {
    const run = setup.run(["verify", file, local]);
    assert.notEqual(run.status, 0, file);
    assert.match(run.stderr, /is not a channel document name/, file);
  }
  assert.equal(setup.calls(), "", "an off-channel read-back still reached the network");
});

// The same name reaches the contents API path and the destination of a downloaded body, so the
// writers are held to it too.
test("publish and fetch refuse a document name that could leave the branch", (t) => {
  for (const mode of ["publish", "fetch"]) {
    const setup = harness(t);
    const run = setup.run([mode, setup.upload, "../main/x.json"]);
    assert.notEqual(run.status, 0, mode);
    assert.match(run.stderr, /is not a channel document name/, mode);
  }
});

// Every URL and every `repos/$repo/…` API path is composed from this one variable, and the
// comment at the top of the script claims the coordinates are checked.
test("a repository that is not an owner/name pair is refused before any request", (t) => {
  for (const GITHUB_REPOSITORY of [
    "onlyname", "a/b/c", "../other/repo", "owner/..", "-x/y", "ow ner/repo", "owner/repo%2f..", "a/", "/b",
  ]) {
    const setup = harness(t, { GITHUB_REPOSITORY });
    const run = setup.run(["url", FILE]);
    assert.notEqual(run.status, 0, JSON.stringify(GITHUB_REPOSITORY));
    assert.match(run.stderr, /GITHUB_REPOSITORY is not an owner\/name pair/, JSON.stringify(GITHUB_REPOSITORY));
    assert.equal(setup.calls(), "");
  }
});

// The poll loop returns the status of its last probe, so a loop that was never allowed to run has
// to refuse rather than report whatever `result` the shell happened to hold. `CHANNEL_VERIFY_TRIES`
// is guarded at the top of the script too; this is the same shape asked of the function that uses
// it, with the operator-facing guard bypassed.
test("a poll that may not probe refuses instead of returning an unset verdict", (t) => {
  const source = readFileSync(channelScript, "utf8");
  const poll = source.match(/poll_public\(\)\s*\{[\s\S]*?\n\}/);
  assert.ok(poll, "studio-update-channel.sh no longer defines poll_public()");
  const root = tempRootFor(t, "studio-poll-");
  const script = path.join(root, "poll.sh");
  writeFileSync(script, [
    "set -euo pipefail",
    "die() { echo \"::error::$*\" >&2; exit 1; }",
    "verify_max_wait=0",
    "verify_wait=0",
    'verify_tries="${1:-0}"',
    poll[0],
    'poll_public serve "https://raw.githubusercontent.com/o/r/studio-update/latest.json" "' + root + '/out" "' + root + '/in"',
  ].join("\n"));
  const run = spawnSync("bash", [script, "0"], { encoding: "utf8" });
  assert.notEqual(run.status, 0, `a poll that may not probe returned a verdict: ${run.stderr}`);
  assert.match(run.stderr, /cannot make a single probe/, "an unrunnable poll reported a verdict instead of refusing");
  assert.doesNotMatch(`${run.stdout}${run.stderr}`, /unbound variable/, "the poll returned a variable that was never set");
  assert.equal(run.stdout, "", "a poll that could not probe printed a verdict");
});


// A branch name reaching `refs/heads/$branch` and every URL built from it is one shape of
// it; a host that is not the one compiled into the client is the other, because then the
// read-back attests to bytes no installed client will ever ask for. Rejected values are
// named, and the only thing a rejected value achieves is no request at all.
test("a branch name that cannot be a git ref is rejected before any request", (t) => {
  for (const CHANNEL_BRANCH of [
    "studio update", "studio?ref=main", "studio#frag", "studio%20update", "/studio-update", "studio-update/",
    "studio//update", "studio..update", "-x", "refs/heads/studio", "..", "$(id)",
  ]) {
    const setup = harness(t, { CHANNEL_BRANCH });
    const run = setup.run(["url", FILE]);
    assert.notEqual(run.status, 0, JSON.stringify(CHANNEL_BRANCH));
    assert.match(run.stderr, /::error::CHANNEL_BRANCH is not a usable branch name/, JSON.stringify(CHANNEL_BRANCH));
    assert.ok(run.stderr.includes(CHANNEL_BRANCH.trim()), "the rejected value is not named in the error");
    assert.equal(setup.calls(), "", `a rejected branch still reached the API: ${JSON.stringify(CHANNEL_BRANCH)}`);
  }
  // What the channel actually uses, and a namespaced drill branch, are both usable. A
  // dotted name is legal in git, so it is legal here: the rule is the ref's shape, not the
  // document names this script happens to write.
  for (const CHANNEL_BRANCH of [BRANCH, "studio-update-beta", "chore/studio-update", "studio-update.sh"]) {
    const setup = harness(t, { CHANNEL_BRANCH });
    assert.equal(setup.run(["url", FILE]).status, 0, CHANNEL_BRANCH);
  }
});

test("a raw host that is not an https host is rejected, naming what was rejected", (t) => {
  for (const RAW_HOST of [
    "http://raw.githubusercontent.com", "https://", "https://raw.githubusercontent.com/", "https://evil.test/path",
    "https://user:pw@evil.test", "https://evil.test:8443", "raw.githubusercontent.com", "https://raw.githubusercontent.com?q=1",
    "https://raw.githubusercontent.com\\..", "",
  ]) {
    const setup = harness(t, { RAW_HOST });
    const run = setup.run(["url", FILE]);
    // An empty override is not an override: `${RAW_HOST:-default}` answers with the default.
    if (RAW_HOST === "") {
      assert.equal(run.status, 0, run.stderr);
      continue;
    }
    assert.notEqual(run.status, 0, RAW_HOST);
    assert.match(run.stderr, /::error::RAW_HOST must be an https:\/\/host with no path, port, or credentials/, RAW_HOST);
    assert.ok(run.stderr.includes(RAW_HOST), `the rejected host is not named in the error: ${RAW_HOST}`);
    assert.equal(setup.calls(), "", `a rejected host still reached the API: ${RAW_HOST}`);
  }
});

// A syntactically fine host pointing somewhere else is the operator's own decision, and
// nothing in this script can tell a mirror from a mistake: `CATALOG_URL` is a `pub const`
// in the client, so the address being the right one is asserted by the release job, which
// can compare the two. Here the job is that the run says so out loud.
test("an override of the channel host is announced rather than swallowed", (t) => {
  const setup = harness(t, { RAW_HOST: "https://mirror.example" });
  const run = setup.run(["url", FILE]);
  assert.equal(run.status, 0, run.stderr);
  assert.equal(run.stdout.trim(), "https://mirror.example/1012905/DeepSeek-Reasonix-rs/studio-update/latest.json");
  assert.match(run.stderr, /::warning::RAW_HOST overrides the channel host clients are built with: https:\/\/mirror\.example/);
  // No warning when nobody overrode it, because the default is what clients read.
  const plain = harness(t, { RAW_HOST: "" });
  assert.doesNotMatch(plain.run(["url", FILE]).stderr, /RAW_HOST overrides/);
});

test("a retry knob that is not a number is refused before any request", (t) => {
  for (const [env, why] of [
    [{ CHANNEL_VERIFY_TRIES: "yes" }, "a word where a count belongs"],
    [{ CHANNEL_VERIFY_TRIES: "6;rm" }, "a command where a count belongs"],
    [{ CHANNEL_VERIFY_TRIES: "0" }, "an allowance of zero, which never asks the address at all"],
    [{ CHANNEL_VERIFY_WAIT: "1.5" }, "a fraction where a whole second belongs"],
    [{ CHANNEL_VERIFY_WAIT: "$((3*3))" }, "an arithmetic expansion where a whole second belongs"],
    [{ CHANNEL_VERIFY_MAX_WAIT: "1e3" }, "an exponent where a whole second belongs"],
    [{ CHANNEL_VERIFY_MAX_WAIT: "330 && curl evil" }, "a command where the ceiling belongs"],
    [{ CHANNEL_VERIFY_TRIES: "-1" }, "a negative allowance"],
    [{ CHANNEL_VERIFY_WAIT: "-3" }, "a negative wait"],
    [{ CHANNEL_VERIFY_MAX_WAIT: "-3" }, "a negative ceiling"],
  ]) {
    const setup = harness(t, env);
    const run = setup.run(["exists"]);
    assert.notEqual(run.status, 0, why);
    assert.match(run.stderr, /::error::/, why);
    assert.equal(setup.calls(), "", `${why}: the knob was used anyway`);
  }
});

// The ceiling is the number the adaptive wait is clamped to, so a ceiling under the floor makes
// the clamp a lie: the loop would advertise "wait the TTL, never less than the floor" and then
// sleep something else entirely. Refused, and both numbers named.
test("a ceiling below the floor is refused rather than silently clamped", (t) => {
  const setup = harness(t, { CHANNEL_VERIFY_WAIT: "30", CHANNEL_VERIFY_MAX_WAIT: "10" });
  const run = setup.run(["exists"]);
  assert.notEqual(run.status, 0, `a ceiling below the floor was accepted: ${run.stderr}`);
  assert.match(run.stderr, /::error::CHANNEL_VERIFY_MAX_WAIT \(10\) must be at least CHANNEL_VERIFY_WAIT \(30\)/);
  assert.equal(setup.calls(), "", "an inconsistent budget was used anyway");
  // Equal is consistent, and a drill with the ceiling switched off entirely is the shipped
  // shape of every other test in this file.
  assert.equal(harness(t, { CHANNEL_VERIFY_WAIT: "30", CHANNEL_VERIFY_MAX_WAIT: "30" }).run(["url", FILE]).status, 0, "a ceiling equal to the floor was refused");
});
