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
# never a first run: only a 404 on the specific path means absent. And a write is
# not done until the public address serves the bytes, so verification goes through
# the same URL an installed client fetches.
#
# Usage (repo, branch and host come from the environment, with defaults):
#   studio-update-channel.sh url     <file>              # public address, for docs and curl
#   studio-update-channel.sh exists                      # ok when the branch is readable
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

# The ref is read before any path: a branch nobody created is a first run, while a
# ref request failing for another reason must not be mistaken for one.
branch_exists() {
  gh api --silent "repos/$repo/git/ref/heads/$branch" >/dev/null 2>&1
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
    # A concurrent writer won the race, and their branch serves the same purpose.
    branch_exists || die "could not create the channel branch $branch"
  fi
}

# The committed blob's sha — the contents API's optimistic-write token — left in
# SHA_OUT, empty when this path has no committed bytes. A ref request can answer 404
# while an unrelated failure answers something else, so only Not Found is absent.
#
# The token travels in a variable and this function runs in the foreground: it used
# to print, and every caller read it as `$(current_sha …)`, so the `die` below only
# ever left that subshell. An API outage then looked exactly like a path nobody had
# written, the merge ran as a first run, and the run died later on the write with
# "upload … was refused" — the one guarantee the release-asset transport used to fail
# immediately on. Aborting here keeps a channel that cannot be READ a broken
# pipeline, never a first run.
current_sha() { # <file>
  local out
  SHA_OUT=""
  if out="$(gh api "repos/$repo/contents/$1?ref=$branch" --jq .sha 2>&1)"; then
    SHA_OUT="$out"
    return 0
  fi
  case "$out" in
    # The ref is gone, not the path. Measured: a contents read of a missing ref
    # answers `No commit found for the ref <name>`, never `Not Found`, and treating
    # that as an absent file would republish the channel over an unreadable branch.
    *"No commit found for the ref"*)
      die "the $branch branch has no commit to read $1 from: $(printf '%s' "$out" | tr '\n' ' ')"
      ;;
    *"Not Found"*) return 0 ;;
    *) die "could not read $1 from the $branch branch: $(printf '%s' "$out" | tr '\n' ' ')" ;;
  esac
}

current_body() { # <file> <dest>
  gh api "repos/$repo/contents/$1?ref=$branch" -H "Accept: application/vnd.github.raw+json" > "$2"
}

if [ "$mode" = "exists" ]; then
  if branch_exists; then exit 0; fi
  echo "channel branch $branch does not exist yet" >&2
  exit 1
fi

if [ "$mode" = "fetch" ]; then
  dest="$2"
  shift 2
  mkdir -p "$dest"
  branch_exists || exit 0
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
  branch_exists || create_branch
  for file in "$@"; do
    [ -s "$src/$file" ] || die "refusing to publish an empty $file"
    probe="$src/$file.committed"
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
      if printf '%s' "$payload" | gh api --silent -X PUT "repos/$repo/contents/$file" --input - 2>"$src/$file.gherr"; then
        echo "published $file to $branch"
        break
      fi
      # A rejected write means the token went stale under us: the caller's
      # read-modify-write has to start again from whoever else's bytes landed.
      attempt=$((attempt + 1))
      if [ "$attempt" -gt 3 ]; then
        die "upload of $file to $branch was refused: $(tr '\n' ' ' < "$src/$file.gherr")"
      fi
      sleep "$verify_wait"
    done
    rm -f "$probe"
  done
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
