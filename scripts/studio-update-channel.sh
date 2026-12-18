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
#   studio-update-channel.sh pull    <url> <dest> <expected-file> # same probe, keeps the body
#   studio-update-channel.sh absent  <url>               # the public URL must answer 404
set -euo pipefail

mode="${1:-}"
repo="${GITHUB_REPOSITORY:-1012905/DeepSeek-Reasonix-rs}"
branch="${CHANNEL_BRANCH:-studio-update}"
raw_host="${RAW_HOST:-https://raw.githubusercontent.com}"
# The backstop on the probe count, derived from the ceiling and the floor below rather than
# sized to be the budget: the read is bounded by CHANNEL_VERIFY_MAX_WAIT elapsing, and this is
# what stops the loop if the clock ever fails to move. One probe more than the ceiling divided
# by the floor — 420/5 buys probes through 420s spent, and a cap of 84 would stop the read five
# seconds short of the allowance it was given, which is the wall clock's decision to make.
verify_tries="${CHANNEL_VERIFY_TRIES:-85}"
verify_wait="${CHANNEL_VERIFY_WAIT:-5}"
# The whole allowance one public read gets, in wall-clock seconds: measured 2026-12-18, a
# channel object carries `Cache-Control: max-age=300` (see remaining_freshness) and the address
# flipped between 236 and 248 seconds after a write. It is the loop's bound, so a short
# advertisement — or a stale entry re-created mid-window — spends the ceiling rather than
# expiring the probe count. Each individual sleep is capped by it too, and a stale answer that
# names no TTL is waited out for this long rather than for the floor.
verify_max_wait="${CHANNEL_VERIFY_MAX_WAIT:-420}"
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
# self-check attest to bytes no shipped client will ever query, `GITHUB_REPOSITORY=x` reaches
# every URL below and every `repos/$repo/…` API path with no shape check at all, and a branch
# name carrying a space, a `?` or a second path separator reaches `-f ref="refs/heads/$branch"`
# and every URL built from it. Shape only, and the rejected value named: the address being the
# one clients read is a different question, and the release job answers it.
if [[ ! "$repo" =~ ^[A-Za-z0-9][A-Za-z0-9._-]*/[A-Za-z0-9][A-Za-z0-9._-]*$ ]]; then
  die "GITHUB_REPOSITORY is not an owner/name pair: $repo"
fi
# The shape above admits dots, and `owner/..` is a pair that addresses no repository while
# still composing into every path this script asks about.
case "$repo" in
  *..*) die "GITHUB_REPOSITORY is not an owner/name pair: $repo carries a dot-dot sequence" ;;
esac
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
# probes, every one a HIT on the pre-write copy. CHANNEL_VERIFY_MAX_WAIT is that whole
# allowance now, so a short one is worth naming on its own and not only in total.
if [ "$verify_tries" -gt 1 ] && [ "$verify_max_wait" -lt 300 ]; then
  echo "::warning::the channel read-back allows ${verify_max_wait}s, under the 300s raw.githubusercontent.com advertises for these documents" >&2
fi

public_url() { # <file>
  if [ -n "$1" ] && ! channel_name "$1"; then
    die "$1 is not a channel document name: one path segment of letters, digits, dot, dash or underscore, with no dot segment and no percent escape"
  fi
  printf '%s/%s/%s/%s\n' "$raw_host" "$repo" "$branch" "$1"
}

# One channel document's name, as a question. The segment is what both the address a client
# reads and the API path this script writes end in, so it carries no separator and no escape.
# An empty name is the channel root itself, which is what `channel_address` compares against and
# `public_url` prints for it, so the question is asked about a real name or not at all.
#
# Rejecting every `%` is the rule, rather than decoding and re-checking, because the two sides
# of that decode do not agree: measured 2026-12-18, `…/studio-update/%2e%2e/main/README.md`
# answers HTTP 200 with `main`'s README while curl reports its effective URL as
# `…/DeepSeek-Reasonix-rs/main/README.md` — libcurl collapsed the encoded dot segment on the way
# out and GitHub served what was left — where the same shape doubled through the dry-run branch
# answers 404 at `…/1012905/main/README.md`, a third repository path. A guard cannot reproduce
# that pair; a name that is not one segment cannot be walked out of the branch at all. No
# document this channel has ever carried needed a percent sign.
channel_doc() { # <segment> — 0 when a channel address may end in this, the bare root included
  case "$1" in
    '') return 0 ;;
    [A-Za-z0-9]*) ;;
    *) return 1 ;;
  esac
  case "$1" in
    *[!A-Za-z0-9._-]*) return 1 ;;
  esac
  return 0
}

# The same question about a name that has to be a document, which is every operand a caller
# hands in: the empty tail is only ever the root this script composes for itself.
channel_name() { # <file>
  if [ -z "$1" ]; then return 1; fi
  channel_doc "$1"
}

# 0 when <url> is this channel's own address, at most one document deep, with the transport's
# own cache-bust allowed through because the transport is what adds it.
on_channel() { # <url>
  local root rest
  root="$(public_url "")"
  rest="${1%%\?*}"
  case "$rest" in
    "$root"*) channel_doc "${rest#"$root"}" ;;
    *) return 1 ;;
  esac
}

channel_address() { # <url>
  if on_channel "$1"; then return 0; fi
  die "$1 is not an address on the $branch branch: ask studio-update-channel.sh url <file>"
}

# A path this script is told to write, or to read the published bytes back from. These verbs run
# in a job holding a write token, and `curl -o "$dest"` turns a leading `-` into an option and a
# bare name into a file in whatever directory the step happened to start in. Absolute, dot-free,
# under a directory that already exists: enough to keep a mistyped operand from becoming an
# arbitrary write, without pretending the operand list is a threat model.
write_target() { # <path> <what it is>
  case "$1" in
    -?*) die "$2 '$1' is not a path, it is an option" ;;
    *..*) die "$2 '$1' carries a dot segment" ;;
    /*) ;;
    *) die "$2 '$1' must be an absolute path, so it does not land in the caller's working directory" ;;
  esac
  [ -d "$(dirname "$1")" ] || die "$2 '$1' is not inside a directory that exists"
}

# The same two rules for an operand this script only reads. The release job names its read-back
# files relative to the workspace, so the absolute-path rule above would only teach the caller to
# route around it; being parsed as an option by `cmp`, or reading somebody else's file, is not.
read_target() { # <path> <what it is>
  case "$1" in
    -?*) die "$2 '$1' is not a path, it is an option" ;;
    *..*) die "$2 '$1' carries a dot segment" ;;
  esac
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
#
# The longest advertisement wins across the whole response, not the last line's: a chain of two
# proxies answers with two `Cache-Control` headers, and waiting out the shorter of them is a
# probe schedule built on the assumption that the friendliest cache in the path is the one
# holding the entry.
remaining_freshness() { # <header-file>
  local ttl age left
  ttl="$(tr -d '\r' < "$1" | awk '
    BEGIN { best = -1 }
    tolower($1) == "cache-control:" {
      line = -1
      for (i = 2; i <= NF; i++) {
        eq = index($i, "=")
        if (eq > 1) {
          key = substr($i, 1, eq - 1)
          val = substr($i, eq + 1) + 0
          if ((key == "max-age" || key == "s-maxage") && val > line) line = val
        }
      }
      if (line >= 0 && line > best) best = line
    }
    END { if (best >= 0) print best }')"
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
#
# No hop is followed, and the address the answer came from is checked as strictly as the one
# that was asked: the body a probe attests to has to be a body this channel's path served.
# Measured 2026-12-18 against this repository's own channel path on `studio-update-dryrun`, and
# against public repositories: `GET …/studio-update-dryrun/channel-dryrun.json` answers
# `HTTP/1.1 200` with no `Location`, `X-Cache: HIT`, `Cache-Control: max-age=300` and
# `num_redirects=0`, and neither a wrong-branch case (`…/facebook/react/maIn/…` -> 404) nor a
# wrong-repo case (`…/Facebook/react/main/README.md` -> 200) redirects on the way. The one 301
# this host does produce for these shapes is plain `http://`, where `curl -L --max-redirs 0`
# exits 47 rather than reporting the answer — so `-L` is simply not passed, which leaves the 3xx
# as the status it is and lets the caller's 200 rule refuse it. `--max-redirs 0` stays so a
# future `-L` cannot hop either.
ask_public() { # <url> <body-dest> <header-dest>
  local answer
  CHANNEL_LAST_STATUS=000
  CHANNEL_LAST_URL=""
  answer="$(curl -sS --proto '=https' --max-redirs 0 --max-time 30 -D "$3" -o "$2" -w '%{http_code} %{url_effective}' "$1" 2>/dev/null)" || answer=""
  case "$answer" in
    [0-9][0-9][0-9]\ *)
      CHANNEL_LAST_STATUS="${answer%% *}"
      CHANNEL_LAST_URL="${answer#* }"
      ;;
  esac
  case "$CHANNEL_LAST_STATUS" in
    '' | *[!0-9]*) CHANNEL_LAST_STATUS=000 ;;
  esac
  if [ -n "$CHANNEL_LAST_URL" ] && ! on_channel "$CHANNEL_LAST_URL"; then
    die "$CHANNEL_LAST_URL is not an address on the $branch branch: the probe for $1 was answered from somewhere else"
  fi
  [ -s "$3" ] || : > "$3"
}

# The public read the transport runs on the address a client runs on, shared by `verify`, by
# `pull` and by `absent`, so no caller has to keep its own copy of the cache behaviour — a
# private copy is how the release job ended up with a weaker rule than the script it calls.
#
#   serve  a 200 whose body is non-empty and byte-equal to <expected-file>, which is not
#          optional. A non-empty body is NOT this document: a CDN error page is non-empty, and
#          so is the copy cached before the write landed, so a read that is told to accept
#          whatever arrives attests success on a stale-but-shape-valid document.
#   absent a 404, and nothing else.
#
# Answers 0 when the address served what was asked, 1 when it never answered at all, and 2
# when it answered something else. Those two failures are different work for whoever reads
# the log — an unreachable edge versus a channel holding the wrong bytes — so they stay
# separate here instead of collapsing into one non-zero, which is the guarantee the release
# step was written around.
#
# Waiting: CHANNEL_VERIFY_MAX_WAIT is a wall-clock allowance for the whole read, and it is the
# bound. A probe count cannot be: an edge advertising `max-age=1` makes every adaptive wait
# collapse to the floor, so a twelve-probe budget expired in about 60 seconds against a 300-second
# entry, which is a false red on any release whose path was warm. So the loop runs to the ceiling,
# and CHANNEL_VERIFY_TRIES is only the backstop for a clock that stops moving — derived from the
# ceiling and the floor rather than sized to be the budget.
#
# Every stale answer buys another wait, not just the first: the entry can be re-created mid-window,
# and one wait per run leaves the flip outside it. The sleep is the freshness this response
# advertises, capped by the ceiling and by the time left in it, floored at CHANNEL_VERIFY_WAIT —
# so no single sleep can exceed the ceiling, and the total cannot either. A cold path (404, or a
# body that matches) never sleeps past the floor and still returns on the first probe.
poll_public() { # <serve|absent> <address> <body-dest> <expected-file>
  local kind="$1" base="$2" dest="$3" expected="$4"
  local deadline gap left headers freshness tried=0 result=1 clamped=0
  # The loop returns `result`, so a run that never entered it must not hand back whatever the
  # last caller left there. Guarded here, where the shape is used, and not only by the operator
  # check at the top of the file: this function is what a probe is, and it refuses to answer for
  # an address it was never allowed to ask.
  if [ "$verify_tries" -lt 1 ]; then
    die "CHANNEL_VERIFY_TRIES=$verify_tries cannot make a single probe, so $base cannot be attested to"
  fi
  if [ "$kind" = "serve" ] && [ ! -s "$expected" ]; then
    die "$base cannot be checked: the published bytes to compare against, $expected, are missing or empty"
  fi
  headers="$(mktemp)"
  POLL_PROBES=0
  deadline=$(( $(date +%s) + verify_max_wait ))
  while :; do
    tried=$((tried + 1))
    POLL_PROBES="$tried"
    ask_public "$(busted_url "$base" "$tried")" "$dest" "$headers"
    result=2
    if [ "$CHANNEL_LAST_STATUS" = "000" ]; then result=1; fi
    if [ "$kind" = "absent" ]; then
      if [ "$CHANNEL_LAST_STATUS" = "404" ]; then
        rm -f "$headers"
        return 0
      fi
    elif [ "$CHANNEL_LAST_STATUS" = "200" ] && [ -s "$dest" ] && cmp -s "$dest" "$expected"; then
      rm -f "$headers"
      return 0
    fi
    left=$(( $(date +%s) ))
    left=$(( deadline - left ))
    if [ "$tried" -ge "$verify_tries" ] || [ "$left" -lt "$verify_wait" ]; then break; fi
    # A TTL to wait out exists only when the edge handed back a body that was not the one
    # wanted. Nothing was cached, or nothing answered: the floor is the right retry gap.
    gap="$verify_wait"
    if [ "$kind" = "serve" ] && [ "$CHANNEL_LAST_STATUS" = "200" ] && [ -s "$dest" ]; then
      freshness="$(remaining_freshness "$headers")"
      # The clamp below is silent unless it bites, and when it bites the read is short: an edge
      # holding the entry longer than the ceiling is waited out only as far as the ceiling goes, so
      # the flip lands outside the window and every release on that path is a deterministic false
      # red. That is not worth failing the read over — the document usually turns up anyway, and a
      # ceiling is a real bound on the job — but the operator has to be told the ceiling is the
      # thing to raise, and not left to infer it from a `does not serve it` line. Once per read,
      # because every probe in a long window would otherwise print the same sentence.
      if [ -n "$freshness" ] && [ "$freshness" -gt "$verify_max_wait" ] && [ "$clamped" = 0 ]; then
        clamped=1
        echo "::warning::$base advertises ${freshness}s of freshness, over the CHANNEL_VERIFY_MAX_WAIT=${verify_max_wait}s this read is capped at; the wait is clamped, so raise that ceiling if this address keeps flipping late" >&2
      fi
      gap="${freshness:-$verify_max_wait}"
      [ "$gap" -gt "$verify_max_wait" ] && gap="$verify_max_wait"
      [ "$gap" -lt "$verify_wait" ] && gap="$verify_wait"
    fi
    [ "$gap" -gt "$left" ] && gap="$left"
    sleep "$gap"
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
    [ "$#" -eq 4 ] || die "usage: $0 pull <url> <dest> <expected-file>"
    ;;
  absent)
    [ "$#" -eq 2 ] || die "usage: $0 absent <url>"
    ;;
  *) die "usage: $0 url|exists|fetch|publish|verify|pull|absent …" ;;
esac

# Absence is decided from the response's status line, never from the prose a failed
# request prints. Measured against this repository with gh 2.104 (2026-12-18):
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
    channel_name "$file" ||
      die "$file is not a channel document name: one path segment, no dot segment, no percent escape"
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
    channel_name "$file" ||
      die "$file is not a channel document name: one path segment, no dot segment, no percent escape"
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
# compiled client constant — and every address they attest to is guarded twice: once here, on the
# string the caller handed in, and once inside `ask_public`, on the address curl was actually
# answered at. Passing an address that is not on this branch is a mistake of exactly the kind
# `pull()` in the release step used to be able to make on its own, and it stops the run.
if [ "$mode" = "pull" ]; then
  channel_address "$2"
  write_target "$3" "the destination pull writes to"
  read_target "$4" "the bytes the address is expected to serve"
  [ -s "$4" ] || die "the bytes $2 is expected to serve, $4, are not there or are empty"
  result=0
  POLL_PROBES=0
  poll_public serve "$2" "$3" "$4" || result=$?
  if [ "$result" = 0 ]; then exit 0; fi
  if [ "$result" = 1 ]; then
    die "$2 was asked $POLL_PROBES times and never answered at all"
  fi
  die "$2 answers HTTP $CHANNEL_LAST_STATUS, which is not the document this run published"
fi

if [ "$mode" = "absent" ]; then
  channel_address "$2"
  sink="$(mktemp)"
  trap 'rm -f "$sink"' EXIT
  result=0
  POLL_PROBES=0
  # Only a 404 is absence, and an address that never answered is not absence either: it is
  # a channel this run cannot see, which is the same broken pipeline every other read here
  # refuses to read as a first run.
  poll_public absent "$2" "$sink" "" || result=$?
  if [ "$result" = 0 ]; then exit 0; fi
  if [ "$result" = 1 ]; then
    die "$2 was asked $POLL_PROBES times and never answered, so its absence cannot be confirmed"
  fi
  die "$2 answers HTTP $CHANNEL_LAST_STATUS where only a 404 is acceptable"
fi

# verify asks the address a client asks. The contents API is authoritative for
# what was committed; only this URL proves the channel is serving it. The probe
# is poll_public's, so the allowance and the cache behaviour live in one place
# and a release cannot run a weaker read-back than the transport describes.
file="$2"
local_file="$3"
# The file name is both the tail of the public address and the API path this branch is read at,
# so it is guarded before either is composed, and the address it produces is handed to the same
# guard the caller-supplied ones get: a read-back that quietly asks `../main/x` attests to a
# document this channel does not hold.
channel_name "$file" ||
  die "$file is not a channel document name: one path segment of letters, digits, dot, dash or underscore"
read_target "$local_file" "the published bytes $file was written from"
address="$(public_url "$file")"
channel_address "$address"
probe="$(mktemp)"
trap 'rm -f "$probe"' EXIT
result=0
POLL_PROBES=0
poll_public serve "$address" "$probe" "$local_file" || result=$?
if [ "$result" = 0 ]; then
  echo "$branch serves $file as written"
  exit 0
fi
# The two failures are different work for whoever reads the log — an address that
# answers nothing is not an address serving an old document — so the reason rides
# along with the sentence every caller already matches on. The probe count rides with
# it, because the two read the same way otherwise: a mismatch after the whole budget is
# a path that never flipped, a mismatch after two probes is a channel holding a
# different document, and only the second one is answered by re-publishing.
if [ "$result" = 1 ]; then
  die "$file was published to $branch but $address does not serve it: $POLL_PROBES probes, none of them answered"
fi
die "$file was published to $branch but $address does not serve it: after $POLL_PROBES probes the last answered HTTP $CHANNEL_LAST_STATUS with $(wc -c < "$probe" | tr -d ' ') bytes"
