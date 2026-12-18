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
# The second rule has a cost that was only measured on 2026-12-18, against this
# repository's own channel: a path that has already been fetched is served from the
# edge copy for the freshness its response advertises — `Cache-Control: max-age=300` —
# and NOTHING a caller puts in the URL changes that, because raw's cache key is the
# path and does not include the query string. So the read-back has to WAIT, over an
# allowance at least as long as that TTL. See busted_url() and poll_public().
#
# Usage (repo, branch and host come from the environment, with defaults):
#   studio-update-channel.sh url     <file>              # public address, for docs and curl
#   studio-update-channel.sh exists                      # ok when the branch answers 2xx
#   studio-update-channel.sh fetch   <dest-dir> <file…>  # committed bytes (404 = absent)
#   studio-update-channel.sh publish <src-dir>  <file…>  # one commit per changed file
#   studio-update-channel.sh verify  <file> <local-file> # the public URL must serve these bytes
#   studio-update-channel.sh pull    <url> <dest> [expected-file] # same probe, keeps the body
#   studio-update-channel.sh absent  <url>               # the public URL must answer 404
set -euo pipefail

mode="${1:-}"
repo="${GITHUB_REPOSITORY:-1012905/DeepSeek-Reasonix-rs}"
branch="${CHANNEL_BRANCH:-studio-update}"
raw_host="${RAW_HOST:-https://raw.githubusercontent.com}"
verify_tries="${CHANNEL_VERIFY_TRIES:-12}"
verify_wait="${CHANNEL_VERIFY_WAIT:-5}"
# The measured freshness a channel object carries (`Cache-Control: max-age=300`, see
# remaining_freshness) plus margin. One adaptive wait is allowed to last this long, and a
# stale answer that names no TTL is waited out for this long rather than for the floor.
verify_max_wait="${CHANNEL_VERIFY_MAX_WAIT:-330}"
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
for knob in "CHANNEL_VERIFY_TRIES=$verify_tries" "CHANNEL_VERIFY_WAIT=$verify_wait" "CHANNEL_VERIFY_MAX_WAIT=$verify_max_wait"; do
  case "${knob#*=}" in
    ''|*[!0-9]*) die "$knob must be a non-negative integer, the retry loop counts on it" ;;
  esac
done
if [ "$verify_tries" -lt 1 ]; then
  die "CHANNEL_VERIFY_TRIES must be at least 1, got $verify_tries"
fi
# The ceiling only means something above the floor: `wait for the TTL, but never less than
# the floor` cannot be honoured by a ceiling below it, and the clamp would silently hand
# back a number neither the operator nor the loop believes.
if [ "$verify_max_wait" -lt "$verify_wait" ]; then
  die "CHANNEL_VERIFY_MAX_WAIT ($verify_max_wait) must be at least CHANNEL_VERIFY_WAIT ($verify_wait), the shorter would never be waited"
fi
# 1 is a drill against a local mirror, so it stays legal — and it is named, because a release must not read a lagging address once.
if [ "$verify_tries" -eq 1 ]; then echo "::warning::CHANNEL_VERIFY_TRIES=1 reads the channel once, with no propagation allowance" >&2; fi
# The other shape of the same mistake: an allowance that is a number but is shorter than
# the freshness the edge is known to hold. Loud, not fatal — an operator aiming this at a
# mirror with no cache may well be right, and the network answers that question, not this
# file. Measured 2026-12-18: a channel path re-fetched for 186 seconds after a write, 24
# probes, every one a HIT on the pre-write copy.
if [ "$verify_tries" -gt 1 ]; then
  allowance=$(( verify_max_wait + verify_wait * (verify_tries - 2) ))
  if [ "$allowance" -lt 300 ]; then
    echo "::warning::the channel read-back allows ${allowance}s, under the 300s raw.githubusercontent.com advertises for these documents" >&2
  fi
fi

public_url() {
  printf '%s/%s/%s/%s\n' "$raw_host" "$repo" "$branch" "$1"
}

# A cache-bust, kept for the two cases it does serve, and NOT for the one it was written
# for. Measured 2026-12-18 against this repository's channel: raw's cache key is the PATH,
# the query string is not part of it. Twenty-four probes over 186 seconds, each with a
# unique `?cb=`, every one answered `X-Cache: HIT` from the pre-write body; the address
# flipped between 236 and 248 seconds, and the plain unbusted URL flipped inside the same
# window as the busted ones. No unique query ever bought an earlier answer, so nothing here
# depends on this one doing so — poll_public waits the advertised TTL out, which is what
# actually works.
#
# Where it still earns its place, and the reason it stays on every probe: a path nobody has
# fetched yet is not in any entry, so the bust guarantees the answer is the origin's and not
# an intermediary's cached negative for a URL someone asked in another shape. That is the
# first publish of a document, and the retired `versions.json` 404 probe, where a stale
# answer is the difference between a pass and a false report.
busted_url() {
  printf '%s?cb=%s-%s-%s\n' "$1" "$$" "$RANDOM" "$2"
}

# The seconds a response says its body may still be served from cache. The header is remote
# input that lands in an arithmetic expression, so only digits survive it; `Age` is subtracted
# when the edge sends one, and this repository's channel answers without it, so the whole TTL
# is waited. A response that advertises no freshness prints nothing at all, which the caller
# treats as the worst measured TTL rather than the best; a window that has already been used up
# (`max-age=0`, or an `Age` past the freshness) prints 0, because there is nothing left to wait.
remaining_freshness() { # <header-file>
  local ttl age left
  ttl="$(tr -d '\r' < "$1" | awk '
    tolower($1) == "cache-control:" {
      best = -1
      for (i = 2; i <= NF; i++) {
        eq = index($i, "=")
        if (eq > 1) {
          key = substr($i, 1, eq - 1)
          val = substr($i, eq + 1) + 0
          if ((key == "max-age" || key == "s-maxage") && val > best) best = val
        }
      }
      if (best >= 0) last = best
    }
    END { if (last >= 0) print last }')"
  case "$ttl" in '' | *[!0-9]*) return 0 ;; esac
  age="$(tr -d '\r' < "$1" | awk 'tolower($1) == "age:" { if ($2 + 0 > last) last = $2 + 0 } END { if (last > 0) print last }')"
  case "$age" in '' | *[!0-9]*) age=0 ;; esac
  left=$(( ttl - age ))
  if [ "$left" -lt 0 ]; then left=0; fi
  printf '%s\n' "$left"
}

# Ask one address for its body and its headers, and report the status the way every other
# read here reports it: from the number, never from the sentence a failed request prints.
# 000 is what a request that never got an answer is, and it is never treated as absence.
# The timeout bounds one probe; the loop bounds the wait, and a hung probe must not spend
# the whole release allowance on a socket that is no longer going to answer.
ask_public() { # <url> <body-dest> <header-dest>
  CHANNEL_LAST_STATUS="$(curl -sS -L --max-time 30 -D "$3" -o "$2" -w '%{http_code}' "$1" 2>/dev/null)" || CHANNEL_LAST_STATUS=000
  case "$CHANNEL_LAST_STATUS" in
    '' | *[!0-9]*) CHANNEL_LAST_STATUS=000 ;;
  esac
  [ -s "$3" ] || : > "$3"
}

# The public read the transport runs on the address a client runs on, shared by `verify`, by
# `pull` and by `absent`, so no caller has to keep its own copy of the cache behaviour — a
# private copy is how the release job ended up with a weaker rule than the script it calls.
#
#   serve  a 200 whose body is non-empty and, when <expected-file> is given, byte-equal to
#          it. A non-empty body is NOT this document: a CDN error page is non-empty, and so
#          is the copy cached before the write landed.
#   absent a 404, and nothing else.
#
# Answers 0 when the address served what was asked, 1 when it never answered at all, and 2
# when it answered something else. Those two failures are different work for whoever reads
# the log — an unreachable edge versus a channel holding the wrong bytes — so they stay
# separate here instead of collapsing into one non-zero, which is the guarantee the release
# step was written around.
#
# Waiting: the floor between probes is CHANNEL_VERIFY_WAIT. Once per run — and only once, or
# a genuinely wrong body costs tries x the TTL — a stale body buys a wait of the freshness
# this response advertises, because that is exactly how long the entry is going to keep
# answering. A cold path (404, or a body that matches) never sleeps past the floor, so it
# still returns on the first probe.
poll_public() { # <serve|absent> <address> <body-dest> <expected-file>
  local kind="$1" base="$2" dest="$3" expected="$4"
  local tried=1 headers freshness want result waited=0
  headers="$(mktemp)"
  while [ "$tried" -le "$verify_tries" ]; do
    ask_public "$(busted_url "$base" "$tried")" "$dest" "$headers"
    result=2
    if [ "$CHANNEL_LAST_STATUS" = "000" ]; then result=1; fi
    if [ "$kind" = "absent" ]; then
      if [ "$CHANNEL_LAST_STATUS" = "404" ]; then
        rm -f "$headers"
        return 0
      fi
    elif [ "$CHANNEL_LAST_STATUS" = "200" ] && [ -s "$dest" ] &&
      { [ -z "$expected" ] || cmp -s "$dest" "$expected"; }; then
      rm -f "$headers"
      return 0
    fi
    if [ "$tried" -lt "$verify_tries" ]; then
      # A TTL to wait out exists only when the edge handed back a body that was not the one
      # wanted. Nothing was cached, or nothing answered: the floor is the right retry gap.
      want="$verify_wait"
      if [ "$waited" = 0 ] && [ "$CHANNEL_LAST_STATUS" = "200" ] && [ -s "$dest" ]; then
        waited=1
        freshness="$(remaining_freshness "$headers")"
        want="${freshness:-$verify_max_wait}"
        [ "$want" -gt "$verify_max_wait" ] && want="$verify_max_wait"
        [ "$want" -lt "$verify_wait" ] && want="$verify_wait"
      fi
      sleep "$want"
    fi
    tried=$((tried + 1))
  done
  rm -f "$headers"
  return "$result"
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
  pull)
    [ "$#" -ge 3 ] && [ "$#" -le 4 ] || die "usage: $0 pull <url> <dest> [expected-file]"
    ;;
  absent)
    [ "$#" -eq 2 ] || die "usage: $0 absent <url>"
    ;;
  *) die "usage: $0 url|exists|fetch|publish|verify|pull|absent …" ;;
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

# The two read verbs the release job calls, on the address `url` printed for it. They take an
# address rather than a file name because the job needs the same string it compares against the
# compiled client constant — but the address is still validated against the channel root here, so
# a hand-built URL cannot be handed to these verbs and attested to. Passing an address that is
# not on this branch is a mistake of exactly the kind `pull()` in the release step used to be able
# to make on its own, and it stops the run.
channel_address() { # <url>
  case "$1" in
    # curl collapses a dot segment out of the path before it sends the request, so a prefix
    # match alone would let `studio-update/../main/x` be attested to as a channel address.
    *..* | */./*)
      die "$1 is not an address on the $branch branch: it carries a dot segment, which curl collapses before the request is made"
      ;;
    "$(public_url "")"*) return 0 ;;
    *) die "$1 is not an address on the $branch branch: ask studio-update-channel.sh url <file>" ;;
  esac
}

if [ "$mode" = "pull" ]; then
  channel_address "$2"
  expected=""
  if [ "$#" -eq 4 ]; then
    [ -s "$4" ] || die "the bytes $2 is expected to serve, $4, are not there or are empty"
    expected="$4"
  fi
  result=0
  poll_public serve "$2" "$3" "$expected" || result=$?
  if [ "$result" = 0 ]; then exit 0; fi
  if [ "$result" = 1 ]; then
    die "$2 was asked $verify_tries times and never answered at all"
  fi
  die "$2 answers HTTP $CHANNEL_LAST_STATUS, which is not the document this run published"
fi

if [ "$mode" = "absent" ]; then
  channel_address "$2"
  sink="$(mktemp)"
  trap 'rm -f "$sink"' EXIT
  result=0
  # Only a 404 is absence, and an address that never answered is not absence either: it is
  # a channel this run cannot see, which is the same broken pipeline every other read here
  # refuses to read as a first run.
  poll_public absent "$2" "$sink" "" || result=$?
  if [ "$result" = 0 ]; then exit 0; fi
  if [ "$result" = 1 ]; then
    die "$2 was asked $verify_tries times and never answered, so its absence cannot be confirmed"
  fi
  die "$2 answers HTTP $CHANNEL_LAST_STATUS where only a 404 is acceptable"
fi

# verify asks the address a client asks. The contents API is authoritative for
# what was committed; only this URL proves the channel is serving it. The probe
# is poll_public's, so the allowance and the cache behaviour live in one place
# and a release cannot run a weaker read-back than the transport describes.
file="$2"
local_file="$3"
address="$(public_url "$file")"
probe="$(mktemp)"
trap 'rm -f "$probe"' EXIT
result=0
poll_public serve "$address" "$probe" "$local_file" || result=$?
if [ "$result" = 0 ]; then
  echo "$branch serves $file as written"
  exit 0
fi
# The two failures are different work for whoever reads the log — an address that
# answers nothing is not an address serving an old document — so the reason rides
# along with the sentence every caller already matches on.
if [ "$result" = 1 ]; then
  die "$file was published to $branch but $address does not serve it: $verify_tries probes, none of them answered"
fi
die "$file was published to $branch but $address does not serve it: the last probe answered HTTP $CHANNEL_LAST_STATUS with $(wc -c < "$probe" | tr -d ' ') bytes"
