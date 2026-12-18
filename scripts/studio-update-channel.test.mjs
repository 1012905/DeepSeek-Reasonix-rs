import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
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
while [ $# -gt 0 ]; do
  case "$1" in
    -X) method="$2"; shift 2 ;;
    --jq) jq="$2"; shift 2 ;;
    -H) accept="$accept $2"; shift 2 ;;
    -f) fields="$fields
$2"; shift 2 ;;
    --input) shift; if [ "$1" = "-" ]; then body="$(cat)"; shift; fi ;;
    -*) shift ;;
    *) endpoint="$1"; shift ;;
  esac
done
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
    echo '{"message":"403: Resource not accessible by integration"}' >&2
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
    if [ ! -f "$REF" ]; then echo '{"message":"Not Found"}' >&2; exit 1; fi
    exit 0
    ;;
  # The request the transport used to make, answered the way the real API answers it
  # (measured 2026-12-18): an empty tree array is refused, so a regression to a trees
  # call fails on GitHub's own words instead of on a stub that quietly allowed it.
  */git/trees)
    echo '{"message":"Invalid tree info","status":"422"}' >&2
    exit 1
    ;;
  */git/commits)
    if [ -n "$FAIL_COMMITS" ]; then echo '{"message":"500: server error"}' >&2; exit 1; fi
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
        if [ -n "$LOSE_RACE" ]; then : > "$REF"; echo '{"message":"422: Reference already exists"}' >&2; exit 1; fi
        if [ -n "$FAIL_REFS" ]; then echo '{"message":"422: ref invalid"}' >&2; exit 1; fi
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
        if [ ! -f "$COMMIT/$file" ]; then echo '{"message":"Not Found"}' >&2; exit 1; fi
        if [ "$FAIL" = "body" ]; then echo "gh: the blob could not be fetched" >&2; exit 1; fi
        # CONCURRENT is another writer landing between this run's token read and its
        # PUT: the bytes on the branch move under us, so the token about to be sent is
        # already stale and the write has to be refused before the retry re-reads it.
        if [ -n "$CONCURRENT" ] && [ ! -f "$COMMIT/.raced" ]; then
          : > "$COMMIT/.raced"
          printf 'race' >> "$COMMIT/$file"
        fi
        cat "$COMMIT/$file"
        exit 0
        ;;
    esac
    # FAIL=sha is an outage; FAIL=ref is the branch gone under a read that already
    # probed it. GitHub answers the two differently and only one of them is absent.
    if [ "$FAIL" = "sha" ]; then echo '{"message":"500: server error"}' >&2; exit 1; fi
    if [ "$FAIL" = "ref" ]; then
      echo '{"message":"No commit found for the ref studio-update","status":"404"}' >&2
      exit 1
    fi
    if [ ! -f "$COMMIT/$file" ]; then echo '{"message":"Not Found"}' >&2; exit 1; fi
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
if [ ! -f "$SERVE/$name" ]; then
  echo "curl: (22) The requested URL returned error: 404" >&2
  exit 22
fi
cp "$SERVE/$name" "$out"
`;

/**
 * A channel branch whose committed bytes live in `$COMMIT`, whose public address
 * answers from `$SERVE`, and whose ref exists while `ref` is left true.
 */
function harness(options = {}) {
  const { ref = true, seed = {}, serve = null, env = {}, ...rest } = options;
  const root = mkdtempSync(path.join(tmpdir(), "studio-channel-"));
  const commit = path.join(root, "commit");
  const served = path.join(root, "serve");
  const upload = path.join(root, "upload");
  const dest = path.join(root, "dest");
  const calls = path.join(root, "calls");
  for (const where of [commit, served, upload, dest]) mkdirSync(where);
  writeFileSync(calls, "");
  const refFile = path.join(root, "branch-ref");
  if (ref) writeFileSync(refFile, "");
  for (const [name, bytes] of Object.entries(seed)) writeFileSync(path.join(commit, name), bytes);
  for (const [name, bytes] of Object.entries(serve ?? seed)) writeFileSync(path.join(served, name), bytes);
  for (const [name, text] of [["gh", GH_STUB], ["curl", CURL_STUB]]) {
    const stub = path.join(root, name);
    writeFileSync(stub, text);
    chmodSync(stub, 0o755);
  }
  const full = {
    ...process.env,
    PATH: `${root}:${process.env.PATH}`,
    CALLS: calls,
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
    CHANNEL_VERIFY_TRIES: "2",
    CHANNEL_VERIFY_WAIT: "0",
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
  // branch, never of one document's path.
  assert.match(readable.calls(), /^gh api --silent repos\/\S+\/git\/ref\/heads\/studio-update$/m);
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
    assert.doesNotMatch(run.stderr, /already carries these bytes/, FAIL);
    if (FAIL === "sha") assert.match(run.stderr, /could not read latest\.json from the studio-update branch/, FAIL);
    // A missing ref must not be read as a path that was never written: the retry-on-
    // absent shape would publish over a branch the script cannot actually see.
    if (FAIL === "ref") assert.match(run.stderr, /No commit found for the ref/, FAIL);
    assert.equal(setup.calls().includes("PUT"), false, `${FAIL}: nothing is written`);
    assert.equal(existsSync(path.join(setup.dest, FILE)), false, FAIL);
  }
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
