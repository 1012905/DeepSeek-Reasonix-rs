import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { chmodSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import { tempRootFor } from "./temp-root.mjs";

const dir = path.dirname(fileURLToPath(import.meta.url));
const indexScript = path.join(dir, "studio-versions-index.sh");
const indexText = readFileSync(indexScript, "utf8");
const channelText = readFileSync(path.join(dir, "studio-update-channel.sh"), "utf8");
const validator = path.join(dir, "validate-studio-versions-index.mjs");

const REPO = "1012905/DeepSeek-Reasonix-rs";
const BRANCH = "studio-update";
const ASSET = "studio-versions.json";
const RAW_HOST = "https://raw.githubusercontent.com"; // the host the transport defaults to, mirrored by the stub
const BASE = `https://github.com/${REPO}/releases/download`;
const PUBLISHED_AT = "2026-12-13T09:08:07Z";

// The published body of one release, in a key order jq must hand back unchanged.
const row = (version, extra = {}) => ({
  publishedAt: `2026-10-3${version.slice(-1)}T00:00:00Z`,
  channel: "stable",
  manifest: `${BASE}/studio-v${version}/latest.json`,
  tag: `studio-v${version}`,
  version: `v${version}`,
  ...extra,
});

const INDEX = {
  schemaVersion: 1,
  updatedAt: "2026-12-01T00:00:00Z",
  versions: [row("2.37.0", { notes: `${BASE}/studio-v2.37.0/notes.md` }), row("2.36.0")],
  withdrawn: [
    {
      ...row("2.36.0"),
      reason: "installer fails its own signature check",
      withdrawnAt: "2026-11-02T00:00:00Z",
    },
    {
      ...row("2.35.0"),
      reason: "blank window on first launch",
      withdrawnAt: "2026-11-01T00:00:00Z",
    },
  ],
};

// The same channel as a release line that never had to withdraw anything.
const PUBLISHED = { schemaVersion: 1, updatedAt: INDEX.updatedAt, versions: INDEX.versions };

// The channel is a branch now, so the fakes answer the endpoints the transport
// actually uses: the ref probe, the contents read and write, and — for the release
// line itself, which is unchanged — `gh release view`. Any other subcommand is a
// call the pipeline no longer makes and fails the run loudly.
//
// The responses are gh's own shapes, measured against api.github.com with gh 2.104: `-i`
// puts the status line first, the body comes after the header block, `--silent` drops the
// body, and a failed request writes `gh: <message> (HTTP <code>)` to stderr. The transport
// decides absence from the status line, so prose-only fakes would let a prose-only
// classification through.
const GH_STUB = `#!/bin/sh
echo "gh $*" >> "$CALLS"
bin="$1"
shift
# A committed blob's sha is what the contents API returns as the write token, so the
# byte count stands in for it: the transport only echoes back a token it read here,
# and never interprets it.
sha_of() { wc -c < "$COMMIT/$1"; }
emit_sha() {
  if [ "$jq" = ".sha" ]; then printf '%s\\n' "$1"; else printf '{"sha":"%s"}\\n' "$1"; fi
}
case "$bin" in
  release)
    want=""
    prev=""
    for arg in "$@"; do
      if [ "$prev" = "--json" ]; then want="$arg"; fi
      prev="$arg"
    done
    if [ "$want" = "assets" ]; then
      if [ -n "$FAIL_ASSETS" ]; then echo "gh: could not read the release" >&2; exit 1; fi
      for name in $TAG_ASSETS; do printf '%s\\n' "$name"; done
      exit 0
    fi
    if [ "$want" = "publishedAt" ]; then printf '%s\\n' "$PUBLISHED_AT"; exit 0; fi
    exit 0
    ;;
  api)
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
    case "$endpoint" in
      */contents/*)
        tail="\${endpoint#*contents/}"
        file="\${tail%%\\?*}"
        if [ "$tail" != "$file" ]; then ref="\${tail#*ref=}"; fi
        ;;
    esac
    publish() {
      if [ -n "$FAIL_PUT" ]; then
        reply 403 "Forbidden" "403: Resource not accessible by integration"
        return 1
      fi
      # The committed blob's sha is the optimistic-write token, so a write has to
      # carry the one this branch just handed back and has to name the channel.
      have=""
      if [ -f "$COMMIT/$file" ]; then have="$(sha_of "$file")"; fi
      if ! printf '%s' "$body" | jq -e --arg sha "$have" --arg branch "$BRANCH" \\
        '((.sha // "") == $sha and .branch == $branch)' >/dev/null; then
        reply 422 "Unprocessable Entity" "Update is not a fast forward"
        return 1
      fi
      # tr because a jq built for Windows ends its output with CRLF, and a carriage
      # return must not become part of what the branch commits.
      if [ -n "$COMMIT_STALE" ]; then
        # the address serves the new bytes while the branch never kept them
        printf '%s' "$body" | jq -j .content | tr -d '\\r' | base64 -d > "$SERVE/$file"
      else
        # COMMIT_MANGLED is the branch keeping a document the address does not: the write is
        # served back intact, and only a re-read of the branch finds what landed there.
        if [ -n "$COMMIT_MANGLED" ]; then
          printf '%s' "$body" | jq -j .content | tr -d '\\r' | base64 -d > "$SERVE/$file"
          case "x$COMMIT_MANGLED" in
            xorder)
              printf '%s' "$body" | jq -j .content | tr -d '\\r' | base64 -d \\
                | jq '.versions |= reverse' > "$COMMIT/$file"
              ;;
            *) printf 'a proxy page where the index should be\\n' > "$COMMIT/$file" ;;
          esac
          return
        fi
        printf '%s' "$body" | jq -j .content | tr -d '\\r' | base64 -d > "$COMMIT/$file"
        # SERVE_STALE is the address still answering with yesterday's body.
        if [ -z "$SERVE_STALE" ]; then cp "$COMMIT/$file" "$SERVE/$file"; fi
      fi
    }
    case "$endpoint" in
      */git/ref/heads/*)
        # REF_FAIL_ON is an outage that arrives between two probes of one run: the ordinal
        # counts the ref probes already logged, so every earlier one answered normally.
        # REF_FAIL_WITH is what it answers, and no non-404 answer is a missing branch.
        probes="$(grep -c 'git/ref/heads/' "$CALLS" 2>/dev/null)"
        probes="\${probes:-1}"
        if [ -n "$REF_FAIL_ON" ] && [ "$probes" -ge "$REF_FAIL_ON" ]; then
          case "x\${REF_FAIL_WITH:-500}" in
            xdown) echo "error connecting to api.github.com" >&2; exit 1 ;;
            x403nf) reply 403 "Forbidden" "Not Found" ;;
            *) reply 500 "Internal Server Error" "500: server error" ;;
          esac
          exit 1
        fi
        if [ "$REF_STATE" = "absent" ]; then reply 404 "Not Found" "Not Found"; exit 1; fi
        if [ "$REF_STATE" = "error" ]; then reply 500 "Internal Server Error" "500: server error"; exit 1; fi
        if [ ! -f "$REF" ]; then reply 404 "Not Found" "Not Found"; exit 1; fi
        reply 200 "OK" ""
        exit $?
        ;;
      # Cutting the branch is the catalog step's job, so these three only answer a
      # publish that found no ref — which the index script never gets to do.
      */git/trees) emit_sha "4b825dc642cb6eb9a060e54bf8d69288fbee4904"; exit 0 ;;
      */git/commits) emit_sha "0000000000000000000000000000000000000000"; exit 0 ;;
      */git/refs)
        case "$fields" in *"ref=refs/heads/$BRANCH"*) : > "$REF"; exit 0 ;; esac
        echo "gh: the created ref is not the channel: $fields" >&2
        exit 1
        ;;
      */contents/*)
        # A read names the branch in the query; a write names it in the payload.
        if [ "$method" != "PUT" ] && [ "$ref" != "$BRANCH" ]; then
          echo "gh: read of ref $ref, not the channel" >&2
          exit 1
        fi
        case "$accept" in
          *vnd.github.raw*)
            if [ ! -f "$COMMIT/$file" ]; then reply 404 "Not Found" "Not Found"; exit 1; fi
            if [ "$GET_FAIL" = "body" ]; then reply 500 "Internal Server Error" "500: server error"; exit 1; fi
            if [ -n "$include" ]; then reply 200 "OK" ""; exit 0; fi
            cat "$COMMIT/$file"
            exit 0
            ;;
        esac
        if [ "$method" = "PUT" ]; then publish; exit $?; fi
        # GET_FAIL names what the token read answers. Only the last case is the path
        # having no committed bytes, and the transport has to ask the status to know it.
        case "x\${GET_FAIL:-none}" in
          xsha) reply 500 "Internal Server Error" "500: server error"; exit 1 ;;
          x403nf) reply 403 "Forbidden" "Not Found"; exit 1 ;;
          xdown) echo "error connecting to api.github.com" >&2; exit 1 ;;
        esac
        if [ ! -f "$COMMIT/$file" ]; then reply 404 "Not Found" "Not Found"; exit 1; fi
        emit_sha "$(sha_of "$file")"
        exit 0
        ;;
    esac
    echo "unexpected gh api call: $method $endpoint" >&2
    exit 99
    ;;
esac
echo "unexpected gh call: $bin $*" >&2
exit 99
`;

// The read-back goes through the address an installed client asks, so the fake
// serves files out of a directory of its own — that is where a stale CDN lives.
//
// The cache key is the path: the `?cb=` the transport carries is dropped here exactly as the
// edge drops it, so a run that passes this fake passes on waiting and not on busting. That is
// the property measured on 2026-12-18, and the merge's read-back is the guarantee it was
// measured against.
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
# Not set by the harness any more: naming it even at its default value makes the transport
# announce an override that nobody made.
public="\${RAW_HOST:-https://raw.githubusercontent.com}/$GITHUB_REPOSITORY/$BRANCH"
case "$url" in
  "$public"/*) ;;
  *) echo "curl: $url is not the channel address" >&2; exit 22 ;;
esac
name="\${url#$public/}"
path="\${name%%\\?*}"
if [ -n "$SERVE_DOWN" ]; then echo "curl: (7) Failed to connect" >&2; exit 7; fi
# The transport asks for the status and the address the answer arrived at, and refuses a probe
# answered anywhere off the branch. Nothing here follows a hop, so the effective address is the
# one that was asked unless SERVE_EFFECTIVE says otherwise.
report() {
  case "$want" in *'%{http_code}'*) printf '%s %s\\n' "$1" "\${2:-$url}";; esac
}
# SERVE_LATE is the propagation lag itself: the edge keeps answering from its old copy until
# that many probes have been made, then it catches up with what the branch committed. Paired
# with SERVE_STALE, which is what stops the publish from syncing the copy on its own.
if [ -n "$SERVE_LATE" ] && [ -f "$COMMIT/$path" ]; then
  if [ "$(grep -c '^curl ' "$CALLS")" -ge "$SERVE_LATE" ]; then cp "$COMMIT/$path" "$SERVE/$path"; fi
fi
if [ -n "$SERVE_NOTHING" ] || [ ! -f "$SERVE/$path" ]; then
  if [ -n "$hdr" ]; then printf 'HTTP/1.1 404 Not Found\\r\\nx-cache: MISS\\r\\n\\r\\n' > "$hdr"; fi
  if [ -n "$out" ]; then printf '404: Not Found\\n' > "$out"; fi
  report 404
  exit 0
fi
if [ -n "$hdr" ]; then printf 'HTTP/1.1 200 OK\\r\\ncache-control: max-age=%s\\r\\n\\r\\n' "\${SERVE_MAXAGE:-300}" > "$hdr"; fi
if [ -n "$out" ]; then cp "$SERVE/$path" "$out"; fi
report 200 "\${SERVE_EFFECTIVE:-$url}"
`;

/**
 * A channel branch whose committed bytes live in `$COMMIT`, whose public address
 * answers from `$SERVE`, and whose ref is readable while `$REF` exists.
 */
function harness(t, seed = INDEX, overrides = {}) {
  const root = tempRootFor(t, "studio-index-");
  const commit = path.join(root, "commit");
  const serve = path.join(root, "serve");
  const calls = path.join(root, "calls");
  mkdirSync(commit);
  mkdirSync(serve);
  writeFileSync(calls, "");
  const ref = path.join(root, "branch-ref");
  writeFileSync(ref, "");
  if (seed === null) {
    // The catalog step publishes the branch, so a first run finds a branch that
    // exists and carries the manifest, but no rollback index yet.
    for (const where of [commit, serve]) {
      writeFileSync(path.join(where, "latest.json"), '{"version":"2.37.0"}\n');
    }
  } else {
    const bytes = typeof seed === "string" ? seed : `${JSON.stringify(seed)}\n`;
    writeFileSync(path.join(commit, ASSET), bytes);
    writeFileSync(path.join(serve, ASSET), bytes);
  }
  for (const [name, text] of [["gh", GH_STUB], ["curl", CURL_STUB]]) {
    const stub = path.join(root, name);
    writeFileSync(stub, text);
    chmodSync(stub, 0o755);
  }
  // Ambient tuning would silently rewrite every budget these tests price, and an inherited
  // RAW_HOST would have the transport announce an override nobody made.
  const ambient = { ...process.env };
  for (const knob of ["CHANNEL_VERIFY_TRIES", "CHANNEL_VERIFY_WAIT", "CHANNEL_VERIFY_MAX_WAIT", "RAW_HOST"]) {
    delete ambient[knob];
  }
  const env = {
    ...ambient,
    PATH: `${root}:${process.env.PATH}`,
    CALLS: calls,
    COMMIT: commit,
    SERVE: serve,
    REF: ref,
    ASSET,
    BRANCH,
    GITHUB_REPOSITORY: REPO,
    CHANNEL_BRANCH: BRANCH,
    CHANNEL_ASSET: ASSET,
    // The transport retries a read-back; a failure-path test must not wait for it.
    CHANNEL_VERIFY_TRIES: "1",
    CHANNEL_VERIFY_WAIT: "0",
    TAG_ASSETS: "notes.md",
    PUBLISHED_AT,
    REF_STATE: "ok",
    ...overrides,
  };
  // A caller that says `null` means "let the transport answer for itself", which is the only way
  // these runs can be made to exercise the shipped budget rather than the pinned one.
  for (const key of Object.keys(env)) if (env[key] === null) delete env[key];
  const run = (args, input = "") =>
    spawnSync("bash", [indexScript, ...args], { encoding: "utf8", env, input, cwd: path.dirname(dir) });
  return {
    run,
    calls: () => readFileSync(calls, "utf8"),
    // The document the branch has committed is what the next run reads; the served
    // bytes are what a client gets. Only a finished merge leaves them equal.
    committed: () => readFileSync(path.join(commit, ASSET), "utf8"),
    served: () => readFileSync(path.join(serve, ASSET), "utf8"),
    body: () => JSON.parse(readFileSync(path.join(commit, ASSET), "utf8")),
  };
}

// The call log is the only window into the transport, so the ordering claims are
// made against it: which endpoint was asked, and in what order.
const hits = (calls, pattern) => calls.split("\n").flatMap((line, i) => (pattern.test(line) ? [i] : []));
const PUT = /gh api --silent -X PUT repos\/[^ ]*\/contents\/studio-versions\.json/;
const RAW_GET = /contents\/studio-versions\.json\?ref=studio-update -H Accept: application\/vnd\.github\.raw/;
const READ_BACK = /curl /;

const merge = (setup, version = "2.40.0", candidate = "false") =>
  setup.run(["merge", `v${version}`, `studio-v${version}`, candidate], "studio-v2.37.0\nstudio-v2.40.0\n");

test("a merge lists the new release first and keeps the older row untouched", (t) => {
  const setup = harness(t);
  const run = merge(setup);
  assert.equal(run.status, 0, run.stderr);
  const body = setup.body();
  assert.equal(body.updatedAt, PUBLISHED_AT);
  assert.deepEqual(body.versions.map((entry) => entry.version), ["v2.40.0", "v2.37.0"]);
  assert.equal(JSON.stringify(body.versions[1]), JSON.stringify(INDEX.versions[0]));
  const added = body.versions[0];
  assert.equal(added.tag, "studio-v2.40.0");
  assert.equal(added.channel, "stable");
  assert.equal(added.publishedAt, PUBLISHED_AT);
  assert.equal(added.manifest, `${BASE}/studio-v2.40.0/latest.json`);
  assert.equal(added.notes, `${BASE}/studio-v2.40.0/notes.md`);
  // One commit on the channel branch, then the address a client asks, then the
  // re-read of what the branch now carries.
  const calls = setup.calls();
  const put = hits(calls, PUT);
  assert.equal(put.length, 1);
  // The read-back asks the client's own address, with the per-attempt query the transport still
  // carries, and it asks for the response headers because the wait is read out of them. The
  // query is not what defeats a stale entry — measured, raw's cache key is the path — so this
  // pin is about the address and the freshness read, not about busting anything.
  assert.match(
    calls,
    /curl -sS --proto =https --max-redirs 0 --max-time \d+ -D \S+ -o \S+ -w %\{http_code\} %\{url_effective\} \S+\/studio-versions\.json\?cb=/,
    "the read-back does not ask the address a client asks, with the freshness the answer carries",
  );
  assert.ok(put[0] < hits(calls, READ_BACK)[0], "the public address is asked only after the write");
  assert.ok(hits(calls, READ_BACK)[0] < hits(calls, RAW_GET).at(-1), "the branch is re-read once the address agrees");
  assert.equal(setup.served(), setup.committed(), "a finished merge leaves no gap between branch and address");
});

test("a withdrawn release stays out of the list and keeps its reason", (t) => {
  const setup = harness(t);
  assert.equal(merge(setup).status, 0);
  const body = setup.body();
  assert.equal(body.versions.some((entry) => entry.version === "v2.36.0"), false);
  assert.deepEqual(body.withdrawn.map((entry) => entry.version), ["v2.36.0", "v2.35.0"]);
  assert.equal(body.withdrawn[0].reason, "installer fails its own signature check");
});

test("a release with no notes asset is listed without a notes field", (t) => {
  const setup = harness(t, INDEX, { TAG_ASSETS: "latest.json" });
  const run = merge(setup);
  assert.equal(run.status, 0, run.stderr);
  assert.equal("notes" in setup.body().versions[0], false);
});

test("the prerelease ranking of the release line is what the index records", (t) => {
  const setup = harness(t);
  assert.equal(merge(setup, "2.41.0-alpha.1", "true").status, 0);
  assert.equal(setup.body().versions[0].channel, "candidate");
});

test("the release's publish time and notes asset are still read from its own release", (t) => {
  const setup = harness(t);
  assert.equal(merge(setup).status, 0);
  const calls = setup.calls();
  assert.match(calls, /gh release view studio-v2\.40\.0 --repo \S+ --json publishedAt --jq \.publishedAt/);
  assert.match(calls, /gh release view studio-v2\.40\.0 --repo \S+ --json assets --jq \.assets\[\]\.name/);
  // The channel stopped being a release: nothing may look it up as one, and the
  // only asset probe left is the version's own notes.md.
  assert.doesNotMatch(calls, /gh release view studio-update/);
  assert.equal((calls.match(/gh release view \S+ --repo \S+ --json assets/g) || []).length, 1);
});

test("a branch with no rollback document starts the index with the one release", (t) => {
  const setup = harness(t, null);
  const run = merge(setup);
  assert.equal(run.status, 0, run.stderr);
  assert.match(run.stdout, /no studio-versions\.json on studio-update yet; the rollback index starts with studio-v2\.40\.0/);
  const body = setup.body();
  assert.deepEqual(body.versions.map((entry) => entry.version), ["v2.40.0"]);
  assert.equal("withdrawn" in body, false);
  // Absence is decided on the one path the index owns, and the index never cuts
  // the branch itself: that is the catalog step's job.
  const calls = setup.calls();
  assert.doesNotMatch(calls, /contents\/latest\.json/);
  assert.doesNotMatch(calls, /git\/refs/);
});

test("KEEP drops the oldest rows and the withdrawn list still rides along", (t) => {
  const seed = {
    schemaVersion: 1,
    updatedAt: "2026-12-01T00:00:00Z",
    versions: [row("2.39.0"), row("2.38.0"), row("2.37.0")],
    withdrawn: [{ ...row("2.36.0"), reason: "bad build", withdrawnAt: "2026-11-02T00:00:00Z" }],
  };
  const setup = harness(t, seed, { KEEP: "2" });
  const run = merge(setup);
  assert.equal(run.status, 0, run.stderr);
  const body = setup.body();
  assert.deepEqual(body.versions.map((entry) => entry.version), ["v2.40.0", "v2.39.0"]);
  assert.equal(body.withdrawn[0].version, "v2.36.0");
});

test("a corrupt published body fails instead of resetting the history", (t) => {
  // A body that is not a versions index is the case the whole script exists for:
  // merging onto it would publish a one-row index over the history the branch
  // carried, so the run stops with that document untouched.
  const setup = harness(t, "{\"versions\": \"not-an-array\"}");
  const run = merge(setup);
  assert.notEqual(run.status, 0);
  assert.match(run.stderr, /studio-versions\.json on studio-update is not a versions index; refusing to overwrite published history/);
  assert.equal(hits(setup.calls(), PUT).length, 0);
  assert.equal(setup.committed(), '{"versions": "not-an-array"}');
});

test("a committed body that cannot be downloaded is its own failure", (t) => {
  // The transport reads the path twice — once for the commit token, once for the
  // bytes — and a read that fails partway must never fall through to a first run.
  const setup = harness(t, INDEX, { GET_FAIL: "body" });
  const run = merge(setup);
  assert.notEqual(run.status, 0);
  assert.match(run.stderr, /could not fetch studio-versions\.json from the studio-update branch/);
  assert.doesNotMatch(run.stderr, /starts with studio-v/);
  assert.equal(hits(setup.calls(), PUT).length, 0);
});

// The transport reads the commit token before it reads anything else, and that read
// runs in the foreground: a contents API that answers 500 has to stop the run on its
// own `::error::` line, not return an empty token that the merge would read as the
// first run of a fresh channel. The release-asset transport failed immediately here;
// this is the guarantee that has to survive the move to a branch.
test("a commit-token read that fails outright is never read as a first run", (t) => {
  const setup = harness(t, INDEX, { GET_FAIL: "sha" });
  const run = merge(setup);
  assert.notEqual(run.status, 0);
  assert.match(run.stderr, /could not fetch studio-versions\.json from the studio-update branch/);
  // The transport's own line, from the call that failed, and nothing after it.
  assert.match(run.stderr, /could not read studio-versions\.json from the studio-update branch/);
  assert.doesNotMatch(run.stderr, /starts with studio-v/);
  assert.doesNotMatch(run.stderr, /was refused/);
  const calls = setup.calls();
  assert.equal(hits(calls, PUT).length, 0);
  assert.doesNotMatch(calls, /--json publishedAt/, "the run stopped before the merge read the release");
  assert.doesNotMatch(calls, RAW_GET, "no body is fetched for a token that never came back");
});

test("an empty published body is read as corruption, never as a first run", (t) => {
  const setup = harness(t, "");
  const run = merge(setup);
  assert.notEqual(run.status, 0);
  assert.match(run.stderr, /studio-versions\.json came back from studio-update empty/);
  assert.match(run.stderr, /could not fetch studio-versions\.json from the studio-update branch/);
  assert.doesNotMatch(run.stderr, /starts with studio-v/);
  assert.equal(hits(setup.calls(), PUT).length, 0);
});

test("an unreadable channel branch is never read as a first run", (t) => {
  for (const REF_STATE of ["absent", "error"]) {
    const setup = harness(t, INDEX, { REF_STATE });
    const run = merge(setup);
    assert.notEqual(run.status, 0, REF_STATE);
    assert.match(
      run.stderr,
      /channel branch studio-update is unreadable; the catalog step publishes it before the index/,
      REF_STATE,
    );
    assert.doesNotMatch(run.stderr, /starts with studio-v/, REF_STATE);
    assert.equal(hits(setup.calls(), PUT).length, 0, REF_STATE);
  }
});

// The defect this whole path exists for: the branch probe ran twice per run, and an
// outage on the second one — after `require_channel` had already been answered — came
// back as "the file is not there", which the merge reads as a first run. The result was a
// green release that committed a one-row index over the published one, so the rows and the
// `withdrawn` revocation list a user depends on simply stopped being served. That claim is
// printed on stdout, so both streams are checked. REF_FAIL_ON counts probe ordinals, so
// this is the fetch-time probe only: the earlier `exists` answered 200 and nothing before
// it failed.
test("an outage on the second probe cannot rewrite a published history into one row", (t) => {
  for (const REF_FAIL_WITH of ["500", "x403nf", "down"]) {
    const label = `probe 2 / ${REF_FAIL_WITH}`;
    const setup = harness(t, INDEX, { REF_FAIL_ON: "2", REF_FAIL_WITH });
    const before = setup.committed();
    const run = merge(setup);
    const said = `${run.stdout}\n${run.stderr}`;
    assert.notEqual(run.status, 0, label);
    // Named as what it is: the API did not answer, not that nobody cut the branch.
    assert.match(run.stderr, /could not tell whether the studio-update branch exists/, label);
    assert.match(
      run.stderr,
      /could not fetch studio-versions\.json from the studio-update branch/,
      label,
    );
    assert.doesNotMatch(said, /has no commit yet/, label);
    assert.doesNotMatch(said, /no studio-versions\.json on studio-update yet/, label);
    assert.doesNotMatch(said, /starts with studio-v/, label);
    assert.equal(hits(setup.calls(), PUT).length, 0, `${label}: the run dies before any write`);
    assert.equal(setup.committed(), before, `${label}: the published document is untouched`);
    assert.equal(setup.served(), before, `${label}: the address clients read is untouched`);
    assert.match(setup.committed(), /"withdrawn"/, label);
    assert.equal(hits(setup.calls(), /git\/ref\/heads\//).length, 2, `${label}: it stopped at the probe`);
  }
});

test("a refused upload is reported as a refusal and never read back", (t) => {
  const setup = harness(t, INDEX, { FAIL_PUT: "1" });
  const run = merge(setup);
  assert.notEqual(run.status, 0);
  assert.match(run.stderr, /upload of studio-versions\.json to the studio-update branch was refused/);
  // The transport retries the write, but a channel that never accepted a commit is
  // never asked what it serves.
  assert.equal(hits(setup.calls(), PUT).length, 3);
  assert.equal(hits(setup.calls(), READ_BACK).length, 0);
});

test("an upload the channel cannot serve back fails the release", (t) => {
  const setup = harness(t, INDEX, { SERVE_NOTHING: "1" });
  const run = merge(setup);
  assert.notEqual(run.status, 0);
  assert.match(run.stderr, /studio-versions\.json was published to studio-update but cannot be read back/);
  assert.match(run.stderr, /does not serve it/);
  const calls = setup.calls();
  const put = hits(calls, PUT);
  assert.equal(put.length, 1);
  // The write was accepted, so it is the address that failed — and nothing is read
  // off the branch after that, because there is nothing left to confirm.
  assert.ok(hits(calls, RAW_GET).every((line) => line < put[0]));
});

test("a public address still serving the previous body fails the release", (t) => {
  // The address is still serving the previous body while the branch has the new one. Busting
  // the query does not argue with that — raw's cache key is the path, measured 2026-12-18 — so
  // what the transport does with it is wait, and when waiting runs out this is still a failure:
  // a channel serving an old index is exactly the one a client would never report.
  const setup = harness(t, INDEX, { SERVE_STALE: "1" });
  const run = merge(setup);
  assert.notEqual(run.status, 0);
  assert.match(run.stderr, /studio-versions\.json was published to studio-update but cannot be read back/);
  assert.equal(setup.served(), `${JSON.stringify(INDEX)}\n`);
});

// The other side of the same scenario, and the one that was wrong: an address that catches up
// a few probes later is a healthy channel on a cold edge, not a corrupt one. The merge used to
// run its read-back with one probe, so the ordinary propagation lag after a contents-API write
// read as "published but cannot be read back" and stopped a release whose publish had
// succeeded. These two runs differ only in the allowance, which is what the claim is about.
test("a channel that catches up inside the allowance is a merge that succeeded", (t) => {
  const lagged = { SERVE_STALE: "1", SERVE_LATE: "3" };
  const patient = harness(t, INDEX, {
    ...lagged, SERVE_MAXAGE: "1", CHANNEL_VERIFY_TRIES: "3", CHANNEL_VERIFY_WAIT: "0", CHANNEL_VERIFY_MAX_WAIT: "60",
  });
  const healed = merge(patient);
  assert.equal(healed.status, 0, `a read-back that caught up on probe 2 stopped the release: ${healed.stderr}`);
  assert.deepEqual(patient.body().versions.map((entry) => entry.version), ["v2.40.0", "v2.37.0"]);
  assert.equal(patient.served(), patient.committed(), "the merge finished with the address still behind the branch");

  // The identical lag, with no allowance to ride it out, is still a failure — and still
  // reported as the read-back, not as a corrupt document. Waiting longer is the fix; reading
  // a slow channel as a broken one, or a broken one as slow, are both still stops.
  const impatient = harness(t, INDEX, {
    ...lagged, SERVE_MAXAGE: "1", CHANNEL_VERIFY_TRIES: "2", CHANNEL_VERIFY_WAIT: "0", CHANNEL_VERIFY_MAX_WAIT: "60",
  });
  const run = impatient.run(["merge", "v2.40.0", "studio-v2.40.0", "false"], "studio-v2.37.0\nstudio-v2.40.0\n");
  assert.notEqual(run.status, 0);
  assert.match(run.stderr, /was published to studio-update but cannot be read back/);
  assert.doesNotMatch(run.stderr, /is not a versions index|not a publishable index/,
    "a slow address was diagnosed as a corrupt channel");
});

// Everything above the two runs above pins a *test* budget, and a pinned budget is unfalsifiable:
// had the transport's shipped CHANNEL_VERIFY_TRIES collapsed to 1, every read-back here would have
// stayed green while a real release started failing. This run asks the merge the question the
// suite has never asked — does the read-back the script actually performs, with the knobs the
// script actually ships, ride out a channel that catches up on its second answer?
test("the merge's read-back succeeds at the budget the transport ships", (t) => {
  const shipped = (knob) => {
    const found = channelText.match(new RegExp(`${knob}:-(\\d+)\\}`));
    assert.ok(found, `studio-update-channel.sh no longer defaults ${knob} in one assignment`);
    return Number(found[1]);
  };
  const tries = shipped("CHANNEL_VERIFY_TRIES");
  const ceiling = shipped("CHANNEL_VERIFY_MAX_WAIT");
  assert.ok(tries > 1, `the transport ships CHANNEL_VERIFY_TRIES=${tries}, which is no allowance at all`);
  assert.ok(
    ceiling >= 300,
    `the transport ships a ${ceiling}s allowance, under the 300s raw.githubusercontent.com holds these documents at`,
  );
  // No budget of its own anywhere in the script's commands (comments describe the transport's):
  // a copy here is the drift that lets a caller be shorter than the network without noticing.
  const commands = indexText.split(/\r?\n/).filter((line) => !/^\s*#/.test(line)).join("\n");
  assert.doesNotMatch(commands, /CHANNEL_VERIFY_[A-Z_]+=/,
    "studio-versions-index.sh carries a propagation budget of its own instead of the transport's");

  // The floor is pinned so the run costs five seconds rather than the shipped ceiling; the
  // address is a probe behind, which the shipped probe count covers and one probe would not.
  const setup = harness(t, INDEX, {
    SERVE_STALE: "1",
    SERVE_LATE: "2",
    SERVE_MAXAGE: "1",
    CHANNEL_VERIFY_TRIES: null,
    CHANNEL_VERIFY_MAX_WAIT: null,
    CHANNEL_VERIFY_WAIT: "1",
  });
  const healed = merge(setup);
  assert.equal(healed.status, 0, `the shipped budget did not ride out a one-probe lag: ${healed.stderr}`);
  assert.equal(setup.served(), setup.committed(), "the merge finished with the address still behind the branch");
});

test("a branch that never kept the new version stops the release", (t) => {

  // The address serves what was uploaded, so the serve check passes; only the
  // re-read of the branch shows that the commit never landed.
  const setup = harness(t, PUBLISHED, { COMMIT_STALE: "1" });
  const run = merge(setup);
  assert.notEqual(run.status, 0);
  assert.match(run.stderr, /the published studio-versions\.json does not list 2\.40\.0/);
  assert.equal(setup.body().versions.some((entry) => entry.version === "v2.40.0"), false);
});

// The guarantee, not the spelling: a channel that serves the write while the branch keeps
// something else is the one failure the address check cannot see, and the row-presence check
// passes on a document the client cannot use. Both shapes below reach the script's second
// validation of the read-back, and neither reaches anything else — deleting that call makes
// the merge report success.
test("a read-back the index cannot validate stops the release", (t) => {
  for (const [shape, diagnosis, other] of [
    ["order", /not newest-first/, "the reordered rows still list the release, so only the validator refuses them"],
    ["corrupt", /is not parseable JSON/, "a body that is not the document at all"],
  ]) {
    const setup = harness(t, PUBLISHED, { COMMIT_MANGLED: shape });
    const run = merge(setup);
    assert.notEqual(run.status, 0, `${shape}: ${other}`);
    assert.match(run.stderr, diagnosis, `${shape}: the run stopped somewhere other than the read-back validation`);
    // The row check the script runs after validating is not what stopped it: naming the
    // validator's own words is what keeps this test about the deleted call.
    assert.doesNotMatch(run.stderr, /does not list 2\.40\.0/, `${shape}: ${other}`);
    assert.equal(hits(setup.calls(), PUT).length, 1, `${shape}: nothing was written, so this is not a publish failure`);
    // The scenario is only worth anything if the branch kept what the address did not.
    assert.notEqual(setup.served(), setup.committed(), `${shape}: address and branch agree, so no re-read divergence was tested`);
  }
});

// Scoped to publish_next's own body on purpose: the release workflow's self-check step calls
// the same validator on a document it downloaded for itself, and an assertion over the whole
// workflow is satisfied by that call site while the merge's read-back goes unchecked.
test("the index script validates the merged body and the read-back separately", () => {
  const body = indexText.match(/publish_next\(\)\s*\{([\s\S]*?)\n\}/);
  assert.ok(body, "studio-versions-index.sh no longer defines publish_next()");
  const validated = [...body[1].matchAll(/validate-studio-versions-index\.mjs"?\s+"?\$\{?(\w+)/g)].map((m) => m[1]);
  assert.deepEqual(validated, ["next", "published"], "publish_next validates one side of the write only");
});

test("a merge that would rewrite identical bytes does not commit again", (t) => {
  const setup = harness(t);
  assert.equal(merge(setup).status, 0);
  const first = setup.committed();
  assert.equal(merge(setup).status, 0);
  assert.equal(hits(setup.calls(), PUT).length, 1, "the second publish found the branch already carrying these bytes");
  assert.equal(setup.committed(), first);
});

test("the asset list of the release being merged stops the run when unreadable", (t) => {
  const setup = harness(t, INDEX, { FAIL_ASSETS: "1" });
  const run = merge(setup);
  assert.notEqual(run.status, 0);
  assert.match(run.stderr, /could not list the assets of studio-v2\.40\.0/);
  assert.equal(hits(setup.calls(), PUT).length, 0);
});

test("a keep bound that would empty the index is refused", (t) => {
  const setup = harness(t, INDEX, { KEEP: "0" });
  const run = merge(setup);
  assert.notEqual(run.status, 0);
  assert.match(run.stderr, /KEEP must be at least 1/);
  assert.equal(setup.calls(), "");
});

test("a release that never got published cannot enter the index", (t) => {
  const setup = harness(t, INDEX, { PUBLISHED_AT: "null" });
  const run = merge(setup);
  assert.notEqual(run.status, 0);
  assert.match(run.stderr, /reports no publishedAt/);
  assert.equal(hits(setup.calls(), PUT).length, 0);
});

test("republishing a withdrawn version stops rather than serving a stale index", (t) => {
  const setup = harness(t);
  const run = setup.run(["merge", "v2.36.0", "studio-v2.36.0", "false"], "");
  assert.notEqual(run.status, 0);
  assert.match(run.stderr, /is not in the merged index/);
  assert.equal(hits(setup.calls(), PUT).length, 0);
});

test("a merged index that is not publishable never reaches the channel", (t) => {
  const broken = {
    schemaVersion: 1,
    updatedAt: "2026-12-01T00:00:00Z",
    versions: [{ ...row("2.37.0"), channel: "" }],
  };
  const setup = harness(t, broken);
  const run = merge(setup);
  assert.notEqual(run.status, 0);
  assert.match(run.stderr, /not a publishable index/);
  assert.match(run.stderr, /versions\[1\]\.channel/);
  assert.equal(hits(setup.calls(), PUT).length, 0);
});

test("withdrawing moves the row out and the branch reads back with its reason", (t) => {
  const setup = harness(t, PUBLISHED);
  const run = setup.run(["withdraw", "2.36.0", "installer will not launch"]);
  assert.equal(run.status, 0, run.stderr);
  const body = setup.body();
  assert.deepEqual(body.versions.map((entry) => entry.version), ["v2.37.0"]);
  assert.equal(body.withdrawn[0].version, "v2.36.0");
  assert.equal(body.withdrawn[0].reason, "installer will not launch");
  assert.equal(hits(setup.calls(), PUT).length, 1);
  assert.ok(hits(setup.calls(), READ_BACK).length >= 1, "the served body is checked before the run reports success");
});

test("restoring puts the row back and drops the withdrawal", (t) => {
  const setup = harness(t, PUBLISHED);
  assert.equal(setup.run(["withdraw", "2.36.0", "installer will not launch"]).status, 0);
  const run = setup.run(["restore", "2.36.0"]);
  assert.equal(run.status, 0, run.stderr);
  const body = setup.body();
  assert.deepEqual(body.versions.map((entry) => entry.version), ["v2.37.0", "v2.36.0"]);
  assert.equal("withdrawn" in body, false);
});

test("withdrawing the last listed release is refused before anything is written", (t) => {
  const seed = { schemaVersion: 1, updatedAt: "2026-12-01T00:00:00Z", versions: [row("2.37.0")] };
  const setup = harness(t, seed);
  const run = setup.run(["withdraw", "2.37.0", "the only build"]);
  assert.notEqual(run.status, 0);
  assert.equal(hits(setup.calls(), PUT).length, 0);
});

test("an index with no rollback document leaves nothing to withdraw", (t) => {
  const setup = harness(t, null);
  const run = setup.run(["withdraw", "2.36.0", "nothing published"]);
  assert.notEqual(run.status, 0);
  assert.match(run.stderr, /studio-update carries no studio-versions\.json, so there is no rollback index to withdraw/);
  assert.equal(hits(setup.calls(), PUT).length, 0);
});

test("the validator rejects an out-of-order or mis-tagged index", (t) => {
  const check = (index) =>
    spawnSync("node", [validator, writeFixture(t, index)], { encoding: "utf8", env: { ...process.env, GITHUB_REPOSITORY: REPO } });
  const good = { schemaVersion: 1, updatedAt: "2026-12-01T00:00:00Z", versions: [row("2.37.0"), row("2.36.0")] };
  assert.equal(check(good).status, 0);
  assert.match(check(good).stdout, /2 release\(s\)/);
  const swapped = { ...good, versions: [row("2.36.0"), row("2.37.0")] };
  const outOfOrder = check(swapped);
  assert.notEqual(outOfOrder.status, 0);
  assert.match(outOfOrder.stderr, /not newest-first/);
  const foreign = {
    ...good,
    versions: [{ ...row("2.37.0"), manifest: `https://example.com/studio-v2.37.0/latest.json` }],
  };
  assert.notEqual(check(foreign).status, 0);
  const envelope = { ...good };
  delete envelope.schemaVersion;
  assert.notEqual(check(envelope).status, 0);
  const both = { ...good, withdrawn: [{ ...row("2.37.0"), reason: "listed anyway" }] };
  assert.notEqual(check(both).status, 0);
});

function writeFixture(t, index) {
  const file = path.join(tempRootFor(t, "studio-valid-"), ASSET);
  writeFileSync(file, JSON.stringify(index));
  return file;
}

test("the validator names the release the pipeline has to have published", (t) => {
  const index = { schemaVersion: 1, updatedAt: "2026-12-01T00:00:00Z", versions: [row("2.37.0")] };
  const file = writeFixture(t, index);
  const node = (args) =>
    spawnSync("node", [validator, file, ...args], { encoding: "utf8", env: { ...process.env, GITHUB_REPOSITORY: REPO } });
  assert.equal(node(["2.37.0", "studio-v2.37.0"]).status, 0);
  assert.notEqual(node(["2.40.0"]).status, 0);
  assert.notEqual(node(["2.37.0", "studio-v2.40.0"]).status, 0);
});
