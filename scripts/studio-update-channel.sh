#!/usr/bin/env bash
# Studio's update channel: two JSON documents on a repository branch.
#
# The channel used to be a release (`studio-update-catalog`) whose only purpose
# was to hold `latest.json` and `studio-versions.json` at an address that never
# moves. A release of that shape is indistinguishable from a version in the
# release list — neither a download nor a note — and the maintainer deleted it and
# asked for nothing like it back. A branch is the same fixed address without
# occupying a slot: the client reads `https://raw.githubusercontent.com/<repo>/
# <branch>/<file>`, and CI writes it through the contents API, which needs no tag
# and lists no release.
#
# Two rules survive the move. A channel that cannot be READ is a broken pipeline,
# never a first run: only the API answering 404 for the specific address means absent.
# And a write is not done until the public address serves the bytes, so verification
# goes through the same URL an installed client fetches.
#
# Usage (repo, branch and host come from the environment, with defaults):
#   studio-update-channel.sh url     <file>              # public address, for docs and curl
#   studio-update-channel.sh exists                      # ok when the branch answers 2xx
#   studio-update-channel.sh fetch   <dest-dir> <file…>  # committed bytes (404 = absent)
#   studio-update-channel.sh publish <src-dir>  <file…>  # one commit per changed file
#   studio-update-channel.sh verify  <file> <local-file> # the public URL must serve these bytes
set -euo pipefail

mode="${1:-}"
repo="${GITHUB_REPOSITORY:-1012905/DeepSeek-Reasonix-rs}"
branch="${CHANNEL_BRANCH:-studio-update}"
raw_host="${RAW_HOST:-https://raw.githubusercontent.com}"
verify_tries="${CHANNEL_VERIFY_TRIES:-6}"
verify_wait="${CHANNEL_VERIFY_WAIT:-5}"
# git's canonical empty tree — the one object every repository has, named by
# `git hash-object -t tree /dev/null`. It is a literal here on purpose; see
# create_branch() for why no API call can produce it.
EMPTY_TREE=4b825dc642cb6eb9a060e54bf8d69288fbee4904

die() {
  echo "::error::$*" >&2
  exit 1
}

# The coordinates above arrive from the environment and every one of them ends up in an
# address a client reads or in a ref this script writes. These scripts run on a
# `studio-v*` push or an approved dispatch, never on a pull request, so what this stops is
# the operator's own mistyped override: `RAW_HOST=https://attacker.example/x` makes the
# self-check attest to bytes no shipped client will ever query, and a branch name carrying
# a space, a `?` or a second path separator reaches `-f ref="refs/heads/$branch"` and
# every URL built from it. Shape only, and the rejected value named: the address being the
# one clients read is a different question, and the release job answers it.
if [[ ! "$branch" =~ ^[A-Za-z0-9][A-Za-z0-9._-]*(/[A-Za-z0-9][A-Za-z0-9._-]*)*$ ]]; then
  die "CHANNEL_BRANCH is not a usable branch name: $branch"
fi
case "$branch" in
  *..*) die "CHANNEL_BRANCH is not a usable branch name: $branch carries a dot-dot sequence, which git refuses in a ref" ;;
  # The script adds the prefix itself, so a name carrying it writes a branch nobody reads
  # (`refs/heads/refs/heads/…`) instead of the channel.
  refs/*) die "CHANNEL_BRANCH is not a usable branch name: $branch already carries the refs/ prefix this script adds" ;;
esac
if [[ ! "$raw_host" =~ ^https://[A-Za-z0-9][A-Za-z0-9.-]*$ ]]; then
  die "RAW_HOST must be an https://host with no path, port, or credentials: $raw_host"
fi
if [ -n "${RAW_HOST:-}" ]; then
  # Not a rejection: a maintainer may aim a drill run at a mirror. Loud, because a channel
  # written somewhere the compiled `CATALOG_URL` does not point updates nobody.
  echo "::warning::RAW_HOST overrides the channel host clients are built with: $raw_host" >&2
fi
for knob in "CHANNEL_VERIFY_TRIES=$verify_tries" "CHANNEL_VERIFY_WAIT=$verify_wait"; do
  case "${knob#*=}" in
    ''|*[!0-9]*) die "$knob must be a non-negative integer, the retry loop counts on it" ;;
  esac
done
if [ "$verify_tries" -lt 1 ]; then
  die "CHANNEL_VERIFY_TRIES must be at least 1, got $verify_tries"
fi
# 1 is a drill against a local mirror, so it stays legal — and it is named, because a release must not read a lagging address once.
if [ "$verify_tries" -eq 1 ]; then echo "::warning::CHANNEL_VERIFY_TRIES=1 reads the channel once, with no propagation allowance" >&2; fi

public_url() {
  printf '%s/%s/%s/%s\n' "$raw_host" "$repo" "$branch" "$1"
}

# A path the contents API has never served still has to be readable, so the
# probe carries a query string the CDN cache key has never seen.
busted_url() {
  printf '%s?cb=%s-%s-%s\n' "$(public_url "$1")" "$$" "$RANDOM" "$2"
}

case "$mode" in
  url)
    [ "$#" -eq 2 ] || die "usage: $0 url <file>"
    public_url "$2"
    exit 0
    ;;
  exists)
    [ "$#" -eq 1 ] || die "usage: $0 exists"
    ;;
  fetch|publish)
    [ "$#" -ge 3 ] || die "usage: $0 $mode <dir> <file…>"
    ;;
  verify)
    [ "$#" -eq 3 ] || die "usage: $0 verify <file> <local-file>"
    ;;
  *) die "usage: $0 url|exists|fetch|publish|verify …" ;;
esac

# Absence is decided from the response's status line, never from the prose a failed
# request prints. Measured against this repository with gh 2.104 (2026-12-23):
# `gh api -i` writes `HTTP/2.0 404 Not Found` as the first line of stdout for an error
# response too, `--silent` drops the body and keeps that line, and `--jq` is IGNORED on
# an error body, which is why this reads a status line rather than a field. A request
# that never reached the API — no route, TLS, a dead host — prints no status line at
# all, and that is 000 here, which is never absence.
#
# Always returns 0: the caller decides what the number means, because the number alone
# does not say. Sets HTTP_STATUS, and HTTP_BODY to the response body — the header block
# is dropped, because the reason phrase of `HTTP/2.0 404 Not Found` says the very words a
# body is being classified on.
api_answer() { # <gh api arguments, endpoint last>
  local out first
  HTTP_STATUS=000
  HTTP_BODY=""
  out="$(gh api -i "$@" 2>/dev/null || true)"
  [ -n "$out" ] || return 0
  first="${out%%$'\n'*}"
  first="${first%$'\r'}"
  case "$first" in
    HTTP[0-9./]*\ [0-9][0-9][0-9]*)
      HTTP_STATUS="${first#* }"
      HTTP_STATUS="${HTTP_STATUS%% *}"
      ;;
  esac
  # awk reads everything: a pipeline that stops early would leave gh's output to SIGPIPE.
  HTTP_BODY="$(printf '%s\n' "$out" | awk '!seen { if ($0 ~ /^[[:space:]]*$/) seen = 1; next } { print }')"
}

# The ref, asked once, into BRANCH_STATE: `present` on 2xx, `absent` only on a 404 for
# this endpoint. It replaced `gh api --silent … >/dev/null 2>&1`, which folded every
# non-zero — 5xx, 401, a secondary rate limit, a TLS failure — into "false", and whose
# consumer in `fetch` answered that with success having written nothing: the merge then
# read an empty file as a channel nobody had created and committed a one-row index over
# the published one, discarding its `withdrawn` list, on a green run. Same reasoning that
# already governed current_sha: a channel that cannot be READ is a broken pipeline, never
# a first run. Stays in the foreground and reports through a variable for the same reason.
probe_branch() {
  api_answer --silent "repos/$repo/git/ref/heads/$branch"
  case "$HTTP_STATUS" in
    2??) BRANCH_STATE=present ;;
    404) BRANCH_STATE=absent ;;
    000) die "could not tell whether the $branch branch exists: the GitHub API did not answer" ;;
    *) die "could not tell whether the $branch branch exists: the API answered HTTP $HTTP_STATUS" ;;
  esac
}

# Create the channel at an empty tree. Cutting it from `main` would freeze a
# snapshot of the source tree that nobody maintains afterwards.
#
# The empty tree is a literal because no request yields it: measured against this
# repository, `POST repos/<repo>/git/trees` with `{"tree":[]}` answers 422
# "Invalid tree info" — the endpoint refuses a tree with no entries, so there is no
# call here that could be made before the commit. What works, measured the same way,
# is pointing `POST repos/<repo>/git/commits` straight at git's canonical empty tree
# object, which it accepts as a parentless root commit and answers with a sha. Do NOT
# "clean this up" back into a trees request: that shape cannot create the branch, and
# it fails only on the first publish of a repository that has never had one.
create_branch() {
  local commit
  if ! commit="$(printf '{"tree":"%s","message":"Studio update channel"}' "$EMPTY_TREE" \
    | gh api -X POST "repos/$repo/git/commits" --input - --jq .sha 2>/dev/null)"; then
    die "could not create the root commit for the $branch branch"
  fi
  if ! gh api --silent -X POST "repos/$repo/git/refs" -f ref="refs/heads/$branch" -f sha="$commit" 2>/dev/null; then
    # A concurrent writer won the race, and their branch serves the same purpose. An
    # outage here stops the publish rather than reporting a branch that was never made.
    probe_branch
    [ "$BRANCH_STATE" = present ] || die "could not create the channel branch $branch"
  fi
}

# The committed blob's sha — the contents API's optimistic-write token — left in
# SHA_OUT, empty when this path has no committed bytes. A 404 answers for several
# reasons that are not an absent path, so the status of the failed request is asked for
# before anything is called absent, and only 404 with this path named as the missing
# thing is.
#
# The token travels in a variable and this function runs in the foreground: it used
# to print, and every caller read it as `$(current_sha …)`, so the `die` below only
# ever left that subshell. An API outage then looked exactly like a path nobody had
# written, the merge ran as a first run, and the run died later on the write with
# "upload … was refused" — the one guarantee the release-asset transport used to fail
# immediately on. Aborting here keeps a channel that cannot be READ a broken
# pipeline, never a first run.
current_sha() { # <file>
  local out status detail
  SHA_OUT=""
  if out="$(gh api "repos/$repo/contents/$1?ref=$branch" --jq .sha 2>&1)"; then
    SHA_OUT="$out"
    return 0
  fi
  # The read failed; ask the same endpoint what it answered, in its own words. Second
  # request, error path only. A transient recovery answers 2xx here, which is not
  # absence either: a token this script cannot read is a broken pipeline, and guessing
  # from a body gh wrote because the transport was down is how history gets rewound.
  detail="$(printf '%s' "$out" | tr '\n' ' ')"
  api_answer "repos/$repo/contents/$1?ref=$branch"
  status="$HTTP_STATUS"
  if [ "$status" = 404 ]; then
    # The ref is gone, not the path. Measured: a contents read of a missing ref
    # answers `No commit found for the ref <name>`, never `Not Found`, and treating
    # that as an absent file would republish the channel over an unreadable branch.
    case "$HTTP_BODY" in
      *"No commit found for the ref"*)
        die "the $branch branch has no commit to read $1 from: $detail"
        ;;
      *"Not Found"*) return 0 ;;
    esac
  fi
  if [ "$status" = 000 ]; then
    die "could not read $1 from the $branch branch: the GitHub API did not answer ($detail)"
  fi
  die "could not read $1 from the $branch branch: HTTP $status ($detail)"
}

current_body() { # <file> <dest>
  gh api "repos/$repo/contents/$1?ref=$branch" -H "Accept: application/vnd.github.raw+json" > "$2"
}

if [ "$mode" = "exists" ]; then
  probe_branch
  if [ "$BRANCH_STATE" = present ]; then exit 0; fi
  echo "channel branch $branch does not exist yet" >&2
  exit 1
fi

if [ "$mode" = "fetch" ]; then
  dest="$2"
  shift 2
  mkdir -p "$dest"
  probe_branch
  if [ "$BRANCH_STATE" = absent ]; then
    # Genuinely not there yet, said out loud: this is the one exit 0 that means an
    # empty channel, and an outage cannot reach it.
    echo "the $branch branch has no commit yet, so $dest stays empty" >&2
    exit 0
  fi
  for file in "$@"; do
    current_sha "$file" || exit 1
    [ -n "$SHA_OUT" ] || continue
    if ! current_body "$file" "$dest/$file"; then
      die "$file is committed on $branch but could not be downloaded"
    fi
    [ -s "$dest/$file" ] || die "$file came back from $branch empty"
  done
  exit 0
fi

if [ "$mode" = "publish" ]; then
  src="$2"
  shift 2
  probe_branch
  [ "$BRANCH_STATE" = present ] || create_branch
  # The two scratch files this loop needs. Not in $src: in the release job that directory
  # is dist/, which `gh release upload "$TAG" dist/*` globs and the manifest script
  # enumerates, so a GitHub error body left here by a failed attempt is a release asset in
  # waiting — harmless today only because the upload step happens to run before this one.
  scratch="$(mktemp -d)"
  trap 'rm -rf "$scratch"' EXIT
  for file in "$@"; do
    [ -s "$src/$file" ] || die "refusing to publish an empty $file"
    probe="$scratch/$file.committed"
    gherr="$scratch/$file.gherr"
    attempt=1
    while :; do
      # Foreground, not `$(…)`: a token this script cannot read has to stop the
      # publish here rather than reach the write with an empty one and be reported
      # as a refused upload three attempts later.
      current_sha "$file" || exit 1
      sha="$SHA_OUT"
      if [ -n "$sha" ] && current_body "$file" "$probe" && cmp -s "$probe" "$src/$file"; then
        echo "$branch already carries these bytes for $file"
        break
      fi
      payload="$(jq -nc --arg branch "$branch" --arg message "Update the Studio $file" \
        --arg content "$(base64 -w0 < "$src/$file")" --arg sha "$sha" \
        '{branch: $branch, message: $message, content: $content}
         + (if $sha == "" then {} else {sha: $sha} end)')"
      if printf '%s' "$payload" | gh api --silent -X PUT "repos/$repo/contents/$file" --input - 2>"$gherr"; then
        echo "published $file to $branch"
        break
      fi
      # A rejected write means the token went stale under us: the caller's
      # read-modify-write has to start again from whoever else's bytes landed.
      attempt=$((attempt + 1))
      if [ "$attempt" -gt 3 ]; then
        die "upload of $file to $branch was refused: $(tr '\n' ' ' < "$gherr")"
      fi
      sleep "$verify_wait"
    done
  done
  rm -rf "$scratch"
  trap - EXIT
  exit 0
fi

# verify asks the address a client asks. The contents API is authoritative for
# what was committed; only this URL proves the channel is serving it.
file="$2"
local_file="$3"
probe="$(mktemp)"
trap 'rm -f "$probe"' EXIT
tried=1
while [ "$tried" -le "$verify_tries" ]; do
  if curl -fsSL "$(busted_url "$file" "$tried")" -o "$probe" && cmp -s "$probe" "$local_file"; then
    echo "$branch serves $file as written"
    exit 0
  fi
  tried=$((tried + 1))
  sleep "$verify_wait"
done
die "$file was published to $branch but $(public_url "$file") does not serve it"
