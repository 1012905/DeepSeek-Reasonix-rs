import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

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
const CURL_STUB = `#!/bin/sh
echo "curl $*" >> "$CALLS"
url=""
out=""
while [ $# -gt 0 ]; do
  case "$1" in
    -o) out="$2"; shift 2 ;;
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
name="\${name%%\\?*}"
# SERVE_LATE is the propagation lag of an eventually consistent address: it keeps answering
# from its own copy until that many requests have been made, then it catches up with the
# bytes the branch committed.
if [ -n "$SERVE_LATE" ] && [ -f "$COMMIT/$name" ]; then
  if [ "$(grep -c '^curl ' "$CALLS")" -ge "$SERVE_LATE" ]; then cp "$COMMIT/$name" "$SERVE/$name"; fi
fi
if [ ! -f "$SERVE/$name" ]; then
  echo "curl: (22) The requested URL returned error: 404" >&2
  exit 22
fi
cp "$SERVE/$name" "$out"
`;

// The read-back waits five seconds between attempts, which is the point of it and the one
// thing no test should spend real time on. The stub records what the loop asked to wait
// for, so the allowance is asserted on its argument rather than on the clock.
const SLEEP_STUB = `#!/bin/sh
echo "$*" >> "$SLEEPS"
`;

/**
 * A channel branch whose committed bytes live in `$COMMIT`, whose public address
 * answers from `$SERVE`, and whose ref exists while `ref` is left true.
 */
function harness(options = {}) {
  const { ref = true, seed = {}, serve = null, env = {}, defaults = false, ...rest } = options;
  const root = mkdtempSync(path.join(tmpdir(), "studio-channel-"));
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
  for (const [name, bytes] of Object.entries(seed)) writeFileSync(path.join(commit, name), bytes);
  for (const [name, bytes] of Object.entries(serve ?? seed)) writeFileSync(path.join(served, name), bytes);
  for (const [name, text] of [["gh", GH_STUB], ["curl", CURL_STUB], ["sleep", SLEEP_STUB]]) {
    const stub = path.join(root, name);
    writeFileSync(stub, text);
    chmodSync(stub, 0o755);
  }
  const ambient = { ...process.env };
  // Stripped before anything is set, so "no override" means no override here too.
  delete ambient.CHANNEL_VERIFY_TRIES;
  delete ambient.CHANNEL_VERIFY_WAIT;
  const full = {
    ...ambient,
    PATH: `${root}:${process.env.PATH}`,
    CALLS: calls,
    SLEEPS: sleeps,
    COMMIT: commit,
    SERVE: served,
    REF: refFile,
    BRANCH,
    RAW_HOST,
    EMPTY_TREE,
    ROOT_COMMIT,
    GITHUB_REPOSITORY: REPO,
    CHANNEL_BRANCH: BRANCH,
    // The read-back retries; a failure-path test must not wait for the retries out.
    ...(defaults ? {} : { CHANNEL_VERIFY_TRIES: "2", CHANNEL_VERIFY_WAIT: "0" }),
    ...env,
    ...rest,
  };
  const run = (args) =>
    spawnSync("bash", [channelScript, ...args], { encoding: "utf8", env: full, cwd: path.dirname(dir) });
  return {
    run,
    upload,
    dest,
    calls: () => readFileSync(calls, "utf8"),
    waits: () => readFileSync(sleeps, "utf8").split(/\r?\n/).filter((line) => line !== ""),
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

test("url is the branch address a client is built with", () => {
  const setup = harness();
  const run = setup.run(["url", FILE]);
  assert.equal(run.status, 0, run.stderr);
  assert.equal(run.stdout.trim(), `${RAW_HOST}/${REPO}/${BRANCH}/${FILE}`);
  // A URL-only verb must not touch the API at all.
  assert.equal(setup.calls(), "");
});

test("exists reports a readable channel and names an absent one", () => {
  const readable = harness();
  assert.equal(readable.run(["exists"]).status, 0);
  // The probe is the ref endpoint and nothing else: existence is a property of the
  // branch, never of one document's path. `-i` is what makes the answer a status code
  // rather than a sentence, and `--silent` keeps the ref object itself out of the pipe.
  assert.match(readable.calls(), /^gh api -i --silent repos\/\S+\/git\/ref\/heads\/studio-update$/m);
  assert.equal(readable.calls().includes("contents"), false);
  const missing = harness({ ref: false });
  const run = missing.run(["exists"]);
  assert.notEqual(run.status, 0);
  assert.match(run.stderr, /channel branch studio-update does not exist yet/);
});

test("a fetch stops on a channel whose ref cannot be read", () => {
  const setup = harness({ ref: false });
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
test("a ref probe that stops answering is never read as a channel nobody created", () => {
  for (const [REF_FAIL_WITH, why] of [
    ["500", "the API is down"],
    ["403nf", "the token lost its access, and the body still says Not Found"],
    ["401", "the credentials were revoked"],
    ["down", "the request never reached the API, so there is no status to read"],
  ]) {
    const setup = harness({ REF_FAIL_ON: "2", REF_FAIL_WITH });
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

test("a publish whose ref probe went quiet creates nothing and writes nothing", () => {
  // The same fold on the write side: `branch_exists || create_branch` would cut a branch
  // at an empty tree over a channel that exists but was not answering, and then commit a
  // single document to it.
  const setup = harness({ REF_FAIL_ON: "1", REF_FAIL_WITH: "500" });
  const name = stage(setup);
  const run = setup.run(["publish", setup.upload, name]);
  assert.notEqual(run.status, 0);
  assert.match(run.stderr, /::error::could not tell whether the studio-update branch exists/);
  assert.equal(hits(setup.calls(), PUT()).length, 0, "nothing is committed onto a channel this run cannot read");
  assert.equal(hits(setup.calls(), REF_POST).length, 0, "no branch is cut over a ref that did not answer");
});

test("a create whose confirming probe went quiet is not reported as a lost race", () => {
  // The POST is refused, and the check that asks whether someone else won it gets no
  // answer. Saying "could not create the channel branch" over an outage would send the
  // operator to the wrong conclusion, so the probe's own error is what the run reports.
  const setup = harness({ ref: false, LOSE_RACE: "1", REF_FAIL_ON: "2", REF_FAIL_WITH: "500" });
  const name = stage(setup);
  const run = setup.run(["publish", setup.upload, name]);
  assert.notEqual(run.status, 0);
  assert.match(run.stderr, /::error::could not tell whether the studio-update branch exists/);
  assert.doesNotMatch(run.stderr, /could not create the channel branch/);
});

test("fetch brings down the committed bytes of a path that exists", () => {
  const body = '{"version":"1.0.0-alpha.7"}\n';
  const setup = harness({ seed: { [FILE]: body } });
  const run = setup.run(["fetch", setup.dest, FILE]);
  assert.equal(run.status, 0, run.stderr);
  assert.equal(readFileSync(path.join(setup.dest, FILE), "utf8"), body);
});

test("a path the branch has never carried is absent, and absent is not an error", () => {
  // Measured on the real API: a 404 whose body says `Not Found` is this exact case — a
  // path with no committed bytes on a ref that reads fine. The first run of a channel
  // depends on reading it that way.
  const setup = harness({ seed: {} });
  const run = setup.run(["fetch", setup.dest, FILE]);
  assert.equal(run.status, 0, run.stderr);
  assert.equal(existsSync(path.join(setup.dest, FILE)), false);
  assert.match(setup.calls(), /contents\/latest\.json\?ref=studio-update/);
});

test("a contents read that fails outright is a broken pipeline, never an absent file", () => {
  for (const FAIL of ["sha", "ref"]) {
    const setup = harness({ FAIL });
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
test("the words Not Found under a status that is not 404 do not mean an absent path", () => {
  for (const [FAIL, why] of [
    ["403nf", "a 403 whose message is Not Found, which is what a token that lost access looks like"],
    ["500nf", "a 500 whose body is not GitHub's at all"],
    ["down", "a request that never reached the API, so it carries no status"],
  ]) {
    const setup = harness({ seed: { [FILE]: '{"version":"1.0.0-alpha.7"}\n' }, FAIL });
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

test("the classification of a failed read is asked of the API, not read out of prose", () => {
  // Only a 404 for this exact path is an absent document, and proving that needs the
  // second request to be visible in the log: a run that decided absence from the first
  // response's wording never asked what the status was.
  const setup = harness({ seed: { [FILE]: '{"version":"1.0.0-alpha.7"}\n' }, FAIL: "403nf" });
  const run = setup.run(["fetch", setup.dest, FILE]);
  assert.notEqual(run.status, 0, run.stderr);
  const asked = hits(setup.calls(), /gh api -i repos\/[^ ]*\/contents\/latest\.json\?ref=studio-update/);
  assert.equal(asked.length, 1, "the failed token read was never classified by its status line");
});

test("a 404 whose body names the missing ref is still the ref, not the path", () => {
  // The distinction predates the status-line read and is load-bearing: GitHub answers a
  // contents read of a ref that does not exist with `No commit found for the ref`, under
  // the same 404 an absent path uses. Both are 404, so the message is the only thing that
  // separates them, and reading the second as the first republishes over a branch the run
  // cannot actually see.
  const setup = harness({ FAIL: "ref" });
  const run = setup.run(["fetch", setup.dest, FILE]);
  assert.notEqual(run.status, 0);
  assert.match(run.stderr, /the studio-update branch has no commit to read latest\.json from/);
  assert.doesNotMatch(run.stderr, /could not read latest\.json/, "the outage wording is not what a gone ref means");
});

test("a fetch whose body will not come down fails instead of skipping the file", () => {
  const setup = harness({ seed: { [FILE]: "{}\n" }, FAIL: "body" });
  const run = setup.run(["fetch", setup.dest, FILE]);
  assert.notEqual(run.status, 0);
  assert.match(run.stderr, /latest\.json is committed on studio-update but could not be downloaded/);
});

test("the first publish cuts the channel at git's empty tree, with no trees request", () => {
  // The defect this file exists for: `POST git/trees` with `{"tree":[]}` is refused
  // (422 "Invalid tree info", measured), so a branch cut that way never happens and
  // the first publish of a repository dies on its own wording. The root commit is
  // built from the empty tree object directly.
  const setup = harness({ ref: false });
  const name = stage(setup);
  const run = setup.run(["publish", setup.upload, name]);
  assert.equal(run.status, 0, run.stderr);
  const calls = setup.calls();
  assert.doesNotMatch(calls, /git\/trees/, "the trees endpoint is not asked at all");
  assert.equal(hits(calls, COMMITS_POST).length, 1);
  assert.match(
    calls,
    new RegExp(`"tree":"${EMPTY_TREE}","message":"Studio update channel"`),
    "the root commit names the canonical empty tree",
  );
  assert.match(calls, REF_POST);
  assert.match(calls, new RegExp(`-f sha=${ROOT_COMMIT}`), "the ref is cut at the commit the API returned");
  assert.ok(setup.refExists());
  assert.equal(setup.committed(), readFileSync(path.join(setup.upload, name), "utf8"));
});

test("a root commit the API refuses stops the publish before any ref is posted", () => {
  const setup = harness({ ref: false, FAIL_COMMITS: "1" });
  const name = stage(setup);
  const run = setup.run(["publish", setup.upload, name]);
  assert.notEqual(run.status, 0);
  assert.match(run.stderr, /could not create the root commit for the studio-update branch/);
  assert.equal(hits(setup.calls(), REF_POST).length, 0);
  assert.equal(setup.refExists(), false);
  assert.equal(hits(setup.calls(), PUT()).length, 0);
});

test("a refused ref POST that left a readable branch is the race it claims to be", () => {
  const setup = harness({ ref: false, LOSE_RACE: "1" });
  const name = stage(setup);
  const run = setup.run(["publish", setup.upload, name]);
  assert.equal(run.status, 0, run.stderr);
  assert.match(setup.calls(), /-X POST repos\/[^ ]*\/git\/refs/);
  assert.equal(setup.committed(), readFileSync(path.join(setup.upload, name), "utf8"));
});

test("a ref POST that leaves nothing readable is still a failure", () => {
  const setup = harness({ ref: false, FAIL_REFS: "1" });
  const name = stage(setup);
  const run = setup.run(["publish", setup.upload, name]);
  assert.notEqual(run.status, 0);
  assert.match(run.stderr, /could not create the channel branch studio-update/);
});

test("publish refuses an empty document instead of blanking the channel", () => {
  const setup = harness();
  writeFileSync(path.join(setup.upload, FILE), "");
  const run = setup.run(["publish", setup.upload, FILE]);
  assert.notEqual(run.status, 0);
  assert.match(run.stderr, /refusing to publish an empty latest\.json/);
  assert.equal(hits(setup.calls(), PUT()).length, 0);
});

test("publish does not commit bytes the branch already carries", () => {
  const body = '{"version":"1.0.0-alpha.7"}\n';
  const setup = harness({ seed: { [FILE]: body } });
  writeFileSync(path.join(setup.upload, FILE), body);
  const run = setup.run(["publish", setup.upload, FILE]);
  assert.equal(run.status, 0, run.stderr);
  assert.match(run.stdout, /studio-update already carries these bytes for latest\.json/);
  assert.equal(hits(setup.calls(), PUT()).length, 0);
});

// The transport writes two scratch files per document: the committed bytes it compares
// against, and the stderr of a refused PUT. In the release job the directory it publishes
// from is dist/, which `gh release upload "$TAG" dist/*` globs and the manifest script
// enumerates — so a scratch file left there by a failed attempt is a release asset, and
// a GitHub error body ships in place of a package. The steps happen to be ordered so the
// upload runs first today; that ordering is not a guarantee anyone would think to check,
// and the files belong in a temporary directory whatever the order.
test("a publish that fails leaves the directory it published from untouched", () => {
  for (const [name, options] of [
    ["a PUT the channel refuses", { FAIL_PUT: "1" }],
    ["a token read the API will not answer", { FAIL: "sha" }],
    ["a branch that vanished under a read", { FAIL: "ref" }],
  ]) {
    const setup = harness(options);
    const staged = stage(setup);
    const run = setup.run(["publish", setup.upload, staged]);
    assert.notEqual(run.status, 0, name);
    // Exactly the one document that was put there. Nothing named `.committed`, nothing
    // named `.gherr`, nothing else at all.
    assert.deepEqual(setup.staged(), [FILE], `${name}: scratch left in the asset directory`);
  }
});

test("a publish that succeeds leaves the directory it published from untouched too", () => {
  const setup = harness();
  const name = stage(setup);
  const run = setup.run(["publish", setup.upload, name]);
  assert.equal(run.status, 0, run.stderr);
  assert.deepEqual(setup.staged(), [FILE]);
});

test("a stale write token is re-read and the write lands on the retry", () => {
  // Another writer commits between our read and our PUT, so the first write is
  // refused; the retry has to start from the token the API returns now — the read the
  // command-substitution shape made impossible to trust.
  const setup = harness({ seed: { [FILE]: '{"a":1}\n' }, CONCURRENT: "1" });
  const body = '{"version":"1.0.0-alpha.8"}\n';
  writeFileSync(path.join(setup.upload, FILE), body);
  const run = setup.run(["publish", setup.upload, FILE]);
  assert.equal(run.status, 0, run.stderr);
  const calls = setup.calls();
  assert.equal(hits(calls, PUT()).length, 2);
  assert.equal(hits(calls, /refusal: Update is not a fast forward/).length, 1);
  assert.equal(setup.committed(), body);
  assert.ok(
    hits(calls, TOKEN_READ()).length >= 2,
    "the retry reads the token again instead of reusing the stale one",
  );
});

test("a write the channel never accepts is reported as a refusal after the retries", () => {
  const setup = harness({ FAIL_PUT: "1" });
  const name = stage(setup);
  const run = setup.run(["publish", setup.upload, name]);
  assert.notEqual(run.status, 0);
  assert.match(run.stderr, /upload of latest\.json to studio-update was refused/);
  assert.equal(hits(setup.calls(), PUT()).length, 3);
  assert.doesNotMatch(run.stderr, /could not read latest\.json/);
});

test("verify asks the address a client asks, past the cache key", () => {
  const body = '{"version":"1.0.0-alpha.7"}\n';
  const setup = harness({ seed: { [FILE]: body } });
  writeFileSync(path.join(setup.upload, FILE), body);
  const run = setup.run(["verify", FILE, path.join(setup.upload, FILE)]);
  assert.equal(run.status, 0, run.stderr);
  assert.match(run.stdout, /studio-update serves latest\.json as written/);
  assert.match(setup.calls(), /curl -fsSL \S+\/latest\.json\?cb=\S+ -o /);
});

test("verify fails when the published bytes are not the bytes served", () => {
  const setup = harness({ seed: { [FILE]: '{"version":"1.0.0-alpha.6"}\n' } });
  const name = stage(setup);
  const run = setup.run(["verify", name, path.join(setup.upload, name)]);
  assert.notEqual(run.status, 0);
  assert.match(
    run.stderr,
    /latest\.json was published to studio-update but https:\/\/raw\.githubusercontent\.com\/\S+\/latest\.json does not serve it/,
  );
  // The retries are the lag allowance; the failure is reported once they run out.
  assert.equal(hits(setup.calls(), /curl /).length, 2);
});

test("verify fails when the address serves nothing at all", () => {
  const setup = harness({ seed: {}, serve: {} });
  const name = stage(setup);
  const run = setup.run(["verify", name, path.join(setup.upload, name)]);
  assert.notEqual(run.status, 0);
  assert.match(run.stderr, /does not serve it/);
});

// Every other verify test overrides both retry knobs, so the values a release actually runs
// on are never executed: the loop could collapse to one immediate probe against an address
// that is eventually consistent, and the whole suite would stay green. Here they are stripped
// from the environment, and the budget is read off the transport's own behavior — how many
// times it asked, and what it waited for — against the default the script declares.
test("verify runs the retry budget the transport ships with", () => {
  const declared = (knob) => {
    const found = readFileSync(channelScript, "utf8").match(new RegExp(`${knob}:-(\\d+)\\}`));
    assert.ok(found, `${knob} is no longer defaulted by a numeric fallback in one assignment`);
    return Number(found[1]);
  };
  const tries = declared("CHANNEL_VERIFY_TRIES");
  const wait = declared("CHANNEL_VERIFY_WAIT");
  assert.ok(tries > 1, `the shipped allowance is ${tries} probe, which is not an allowance`);
  assert.ok(wait > 0, `the shipped propagation allowance is ${wait}s, which is no wait at all`);

  // The address lags and then catches up with the committed bytes, which is the ordinary
  // shape of a read taken moments after a contents-API write.
  const late = harness({
    seed: { [FILE]: '{"version":"1.0.0-alpha.8"}\n' },
    serve: { [FILE]: '{"version":"1.0.0-alpha.6"}\n' },
    SERVE_LATE: "3",
    defaults: true,
  });
  const name = stage(late, '{"version":"1.0.0-alpha.8"}\n');
  const caught = late.run(["verify", name, path.join(late.upload, name)]);
  assert.equal(caught.status, 0, `a channel that caught up on request 3 was read as a failure: ${caught.stderr}`);
  assert.equal(hits(late.calls(), PROBE).length, 3, "a single probe was accepted as the read-back");
  assert.deepEqual(late.waits(), [String(wait), String(wait)], "the retry ran without waiting out the propagation lag");

  // The exhaustion count is the declared budget, and the wait between attempts is the
  // declared one: a loop that kept the same exit code but stopped asking twice, or asked
  // twice back to back, fails here rather than on the next release's timing.
  const stale = harness({ seed: {}, serve: {}, defaults: true });
  const missing = stage(stale);
  const never = stale.run(["verify", missing, path.join(stale.upload, missing)]);
  assert.notEqual(never.status, 0);
  assert.match(never.stderr, /does not serve it/);
  assert.equal(hits(stale.calls(), PROBE).length, tries, "verify did not spend the budget it declares");
  assert.deepEqual(stale.waits(), Array.from({ length: tries }, () => String(wait)));

  // An allowance of one is a legitimate drill against a mirror, so it is not refused — but a
  // release that runs it silently has no propagation allowance left, and says so.
  const once = harness({ seed: {}, serve: {}, defaults: true, CHANNEL_VERIFY_TRIES: "1" });
  const collapsed = stage(once);
  const single = once.run(["verify", collapsed, path.join(once.upload, collapsed)]);
  assert.notEqual(single.status, 0);
  assert.equal(hits(once.calls(), PROBE).length, 1);
  assert.match(
    single.stderr,
    /::warning::CHANNEL_VERIFY_TRIES=1/,
    "a single-probe allowance reaches a release without being named",
  );
  const full = harness({ seed: {}, serve: {}, defaults: true });
  assert.doesNotMatch(full.run(["verify", stage(full), path.join(full.upload, FILE)]).stderr, /::warning::CHANNEL_VERIFY_TRIES/);
});

// The channel coordinates come from the environment, and they run only where a person or
// a tag put them there — so the failure to protect against is the operator's own typo.
// A branch name reaching `refs/heads/$branch` and every URL built from it is one shape of
// it; a host that is not the one compiled into the client is the other, because then the
// read-back attests to bytes no installed client will ever ask for. Rejected values are
// named, and the only thing a rejected value achieves is no request at all.
test("a branch name that cannot be a git ref is rejected before any request", () => {
  for (const CHANNEL_BRANCH of [
    "studio update", "studio?ref=main", "studio#frag", "studio%20update", "/studio-update", "studio-update/",
    "studio//update", "studio..update", "-x", "refs/heads/studio", "..", "$(id)",
  ]) {
    const setup = harness({ CHANNEL_BRANCH });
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
    const setup = harness({ CHANNEL_BRANCH });
    assert.equal(setup.run(["url", FILE]).status, 0, CHANNEL_BRANCH);
  }
});

test("a raw host that is not an https host is rejected, naming what was rejected", () => {
  for (const RAW_HOST of [
    "http://raw.githubusercontent.com", "https://", "https://raw.githubusercontent.com/", "https://evil.test/path",
    "https://user:pw@evil.test", "https://evil.test:8443", "raw.githubusercontent.com", "https://raw.githubusercontent.com?q=1",
    "https://raw.githubusercontent.com\\..", "",
  ]) {
    const setup = harness({ RAW_HOST });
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
test("an override of the channel host is announced rather than swallowed", () => {
  const setup = harness({ RAW_HOST: "https://mirror.example" });
  const run = setup.run(["url", FILE]);
  assert.equal(run.status, 0, run.stderr);
  assert.equal(run.stdout.trim(), "https://mirror.example/1012905/DeepSeek-Reasonix-rs/studio-update/latest.json");
  assert.match(run.stderr, /::warning::RAW_HOST overrides the channel host clients are built with: https:\/\/mirror\.example/);
  // No warning when nobody overrode it, because the default is what clients read.
  const plain = harness({ RAW_HOST: "" });
  assert.doesNotMatch(plain.run(["url", FILE]).stderr, /RAW_HOST overrides/);
});

test("a retry knob that is not a number is refused before any request", () => {
  for (const [env, why] of [
    [{ CHANNEL_VERIFY_TRIES: "yes" }, "a word where a count belongs"],
    [{ CHANNEL_VERIFY_TRIES: "6;rm" }, "a command where a count belongs"],
    [{ CHANNEL_VERIFY_TRIES: "0" }, "an allowance of zero, which never asks the address at all"],
    [{ CHANNEL_VERIFY_WAIT: "1.5" }, "a fraction where a whole second belongs"],
    [{ CHANNEL_VERIFY_TRIES: "-1" }, "a negative allowance"],
    [{ CHANNEL_VERIFY_WAIT: "-3" }, "a negative wait"],
  ]) {
    const setup = harness(env);
    const run = setup.run(["exists"]);
    assert.notEqual(run.status, 0, why);
    assert.match(run.stderr, /::error::/, why);
    assert.equal(setup.calls(), "", `${why}: the knob was used anyway`);
  }
});
