#!/usr/bin/env bash
# Read-modify-write of Studio's published rollback index.
#
# The index is the `studio-versions.json` document on the update channel branch:
# the newest-first list of releases a Rust client may move back to. This script
# owns the whole cycle so no caller can leave the document half-written — fetch,
# merge through the pure scripts, validate, publish, then re-read what the
# channel actually serves. Missing document on a merge is the normal first run; a
# corrupt body is a failure, because losing the published history is what this
# file exists to prevent.
#
# Usage (channel branch, document name and keep bound come from env, with defaults):
#   studio-versions-index.sh merge    <version> <tag> <candidate>   # studio-v* tags on stdin
#   studio-versions-index.sh withdraw <version> <reason>
#   studio-versions-index.sh restore  <version>
set -euo pipefail

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
mode="${1:-}"
repo="${GITHUB_REPOSITORY:-1012905/DeepSeek-Reasonix-rs}"
export GITHUB_REPOSITORY="$repo"
channel_branch="${CHANNEL_BRANCH:-studio-update}"
asset="${CHANNEL_ASSET:-studio-versions.json}"
keep="${KEEP:-20}"
channel_script="$script_dir/studio-update-channel.sh"

usage() {
  echo "usage: $0 merge <version> <tag> <candidate> | withdraw <version> <reason> | restore <version>" >&2
  exit 2
}
case "$keep" in
  ''|*[!0-9]*)
    echo "::error::KEEP must be a positive integer, got $keep" >&2
    exit 2
    ;;
esac
if [ "$keep" -lt 1 ]; then
  echo "::error::KEEP must be at least 1, got $keep" >&2
  exit 2
fi

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
current="$work/base/$asset"
next="$work/next.json"
published="$work/verify/$asset"
mkdir -p "$work/base" "$work/upload" "$work/verify"

# gh's --pattern is an unanchored substring match, so an asset's existence is
# decided by exact name from the release's own list; the pattern is transport only.
asset_present() { # <release> <asset-name>
  local names
  if ! names="$(gh release view "$1" --repo "$repo" --json assets --jq '.assets[].name')"; then
    echo "::error::could not list the assets of $1" >&2
    exit 1
  fi
  case $'\n'"$names"$'\n' in
    *$'\n'"$2"$'\n'*) return 0 ;;
    *) return 1 ;;
  esac
}

# A channel branch that cannot be read is a broken pipeline, never a first run.
require_channel() {
  if ! bash "$channel_script" exists; then
    echo "::error::channel branch $channel_branch is unreadable; the catalog step publishes it before the index" >&2
    exit 1
  fi
}

# Success means the channel served a body for $asset; absence exits non-zero so the
# caller never confuses an empty read with a published index.
fetch_current() {
  if ! bash "$channel_script" fetch "$work/base" "$asset"; then
    echo "::error::could not fetch $asset from the $channel_branch branch" >&2
    exit 1
  fi
  if [ ! -s "$current" ]; then
    return 1
  fi
  if ! jq -e '.versions | type == "array"' "$current" >/dev/null 2>&1; then
    echo "::error::$asset on $channel_branch is not a versions index; refusing to overwrite published history" >&2
    exit 1
  fi
  return 0
}

# publish_next uploads the merged body and re-reads the channel's answer, so a
# write that GitHub refused or rewrote fails here instead of at the next client.
publish_next() { # <verify-function> <version-for-shape-check> <tag-for-shape-check>
  local verify="$1" check_version="${2:-}" check_tag="${3:-}"
  if ! node "$script_dir/validate-studio-versions-index.mjs" "$next" "$check_version" "$check_tag"; then
    echo "::error::the merged $asset is not a publishable index" >&2
    exit 1
  fi
  cp "$next" "$work/upload/$asset"
  if ! bash "$channel_script" publish "$work/upload" "$asset"; then
    echo "::error::upload of $asset to the $channel_branch branch was refused" >&2
    exit 1
  fi
  # The read-back goes through the address an installed client asks, not the API
  # that just accepted the write: a channel that cannot serve what was written
  # stops the release.
  if ! bash "$channel_script" verify "$asset" "$work/upload/$asset"; then
    echo "::error::$asset was published to $channel_branch but cannot be read back" >&2
    exit 1
  fi
  if ! bash "$channel_script" fetch "$work/verify" "$asset"; then
    echo "::error::$asset was published to $channel_branch but could not be read from it" >&2
    exit 1
  fi
  if [ ! -s "$published" ]; then
    echo "::error::$asset is not committed on $channel_branch after a publish that reported success" >&2
    exit 1
  fi
  node "$script_dir/validate-studio-versions-index.mjs" "$published"
  "$verify" "$published"
}

verify_merged() {
  if ! jq -e --arg v "$bare_version" '[.versions[].version | ltrimstr("v")] | index($v) != null' "$1" >/dev/null; then
    echo "::error::the published $asset does not list $bare_version" >&2
    exit 1
  fi
}

verify_withdrawn() {
  local query='(.versions | map(select((.version | ltrimstr("v")) == $v)) | length == 0)
    and ((.withdrawn // []) | map(select((.version | ltrimstr("v")) == $v and .reason == $reason)) | length == 1)'
  if ! jq -e --arg v "$bare_version" --arg reason "$reason" "$query" "$1" >/dev/null; then
    echo "::error::the published $asset does not record $bare_version as withdrawn with its reason" >&2
    exit 1
  fi
}

verify_restored() {
  local query='(.withdrawn // [] | map(select((.version | ltrimstr("v")) == $v)) | length == 0)
    and ((.versions | map(select((.version | ltrimstr("v")) == $v)) | length) == 1)'
  if ! jq -e --arg v "$bare_version" "$query" "$1" >/dev/null; then
    echo "::error::the published $asset does not list the restored $bare_version" >&2
    exit 1
  fi
}

merged_once() { # $1: path; the version appears in versions[] exactly once
  if ! jq -e --arg v "$bare_version" '[.versions[].version | ltrimstr("v")] | map(select(. == $v)) | length == 1' "$1" >/dev/null; then
    echo "::error::$bare_version is not in the merged index; a withdrawn release needs restore first" >&2
    exit 1
  fi
}

case "$mode" in
  merge)
    [ "$#" -eq 4 ] || usage
    release_version="$2"
    release_tag="$3"
    candidate="$4"
    bare_version="${release_version#v}"
    require_channel
    source="-"
    if fetch_current; then
      source="$current"
    else
      echo "no $asset on $channel_branch yet; the rollback index starts with $release_tag"
    fi
    if ! published_at="$(gh release view "$release_tag" --repo "$repo" --json publishedAt --jq .publishedAt)"; then
      echo "::error::could not read the published time of $release_tag" >&2
      exit 1
    fi
    if [ -z "$published_at" ] || [ "$published_at" = "null" ]; then
      echo "::error::release $release_tag reports no publishedAt; an unpublished release cannot enter the index" >&2
      exit 1
    fi
    notes=""
    if asset_present "$release_tag" notes.md; then
      notes="https://github.com/$repo/releases/download/$release_tag/notes.md"
    fi
    release_tags=""
    if [ ! -t 0 ]; then
      release_tags="$(cat)"
    fi
    # studio-release-flags.sh owns how a release ranks: its prerelease flag is the
    # candidate line, and anything else entered as stable. Nothing filters on it.
    flags="$(printf '%s\n' "$release_tags" | bash "$script_dir/studio-release-flags.sh" "$release_tag" "$candidate")"
    channel=stable
    case "$flags" in
      *--prerelease*) channel=candidate ;;
    esac
    bash "$script_dir/update-versions-index.sh" "$source" "$release_version" "$release_tag" \
      "$channel" "$published_at" "$keep" "$notes" > "$next"
    merged_once "$next"
    publish_next verify_merged "$bare_version" "$release_tag"
    echo "$asset on $channel_branch now carries $release_tag ($channel, published $published_at)"
    ;;
  withdraw | restore)
    version="${2:-}"
    reason=""
    if [ "$mode" = "withdraw" ]; then
      [ "$#" -eq 3 ] || usage
      reason="$3"
    else
      [ "$#" -eq 2 ] || usage
    fi
    bare_version="${version#v}"
    require_channel
    if ! fetch_current; then
      echo "::error::$channel_branch carries no $asset, so there is no rollback index to $mode" >&2
      exit 1
    fi
    at="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
    if [ "$mode" = "withdraw" ]; then
      bash "$script_dir/withdraw-version.sh" "$current" "$version" "$reason" "$at" > "$next"
      publish_next verify_withdrawn
      echo "$asset on $channel_branch withdrew $version"
    else
      bash "$script_dir/withdraw-version.sh" "$current" --restore "$version" "$at" > "$next"
      publish_next verify_restored
      echo "$asset on $channel_branch restored $version"
    fi
    ;;
  *)
    usage
    ;;
esac
