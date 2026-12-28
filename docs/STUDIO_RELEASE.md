---
owner: @esengine
backup: @SivanCola
status: active
reviewed: 2026-12-18
---

# Studio release runbook

Workflow: `.github/workflows/release-studio-tauri.yml` (`Release Studio (Tauri)`). Trigger: push of a
`studio-vX.Y.Z` tag. `main` is this repository's only release line; the retired Go desktop line is
where the older `studio-v2.*` tags came from, and nothing here builds from that branch.

One run publishes one release and writes one branch: the new `studio-vX.Y.Z` tag, and the two
documents the installed client reads, committed to the orphan `studio-update` branch and served
raw. The branch is not a release, so the release list holds versions and nothing else.

The whole workflow holds the `studio-catalog` concurrency group with `cancel-in-progress: false`,
because the channel is one branch two workflows rewrite: a release queued behind another waits its
turn instead of racing it, and a run never cancels a half-finished catalog write.

What those documents say, and what a client does with them, is `docs/UPDATE.md`. This page is the
operator's procedure: how to cut a release, and which checks say it landed.

## 1. Owners

| Role | Person | Responsibility |
| --- | --- | --- |
| Release owner | @esengine | Decides the version, writes the notes, pushes the tag, verifies, recovers. |
| Backup | @SivanCola | Runs this runbook when the release owner is unavailable. |

## 2. Preconditions

| ID | Check | Command |
| --- | --- | --- |
| P1 | The release commit is the fetched head of `origin/main`. | `git fetch origin main && git rev-parse origin/main` |
| P2 | `CI` succeeded on that commit — it runs on every push to `main`. `studio-tauri` ran there too when the commit touched `GUI/desktop-tauri/**` or the eventwire contract, since it is path-filtered; `dsh-plugin` answers on the pull request, not on the merged commit. A flaky job is rerun, not ignored. | `gh run list --branch main --commit <sha> --json name,conclusion` |
| P3 | The six identity files agree and the notes for that version exist. `cargo xtask release` takes the workspace `[workspace.package]` version from `Cargo.toml` and compares it against the version mirrored in `GUI/desktop-tauri/src-tauri/Cargo.toml`, `GUI/desktop-tauri/src-tauri/tauri.conf.json` and `GUI/desktop-tauri/package.json`; against the two `studio-v<version>` pins in `.github/workflows/studio-live-published-sidecar.yml`, the `tag` dispatch default and the `STUDIO_TAG` fallback a scheduled run reads; and against the `studio-v<version>` entry in `Core/crates/serve/testdata/minisig/published-sc.json`, which is judged by the state that entry declares rather than by a number matching: either a 128-character BLAKE2b-512 digest over the release's bootstrap asset, or — for this line's own tag alone — `pending_publish` naming that tag and no digest, which the run prints as owed to a commit after the release publishes. A declaration beside a digest, or on a tag this line no longer carries, is a violation, and the file carries no `version` field. It requires `release-notes/studio/<version>.md`, fails when a note is newer than the workspace version, and fails outright when any of the six cannot be read. | `cargo xtask release` |
| P4 | The version is valid semver with no leading `v`, and the tag will be `studio-v` plus it. A prerelease segment (`-alpha.N`) is read by the workflow as a candidate. | `git tag -l 'studio-v*' --sort=-v:refname \| head -1` |
| P5 | The notes pass the standards gate: the `release-note` rule holds their headings and references, `doc-prose` their width. | `cargo xtask lint --only release-notes/studio/X.Y.Z.md` (whole tree: `make check`) |
| P6 | The `studio-release` environment and the two minisign secrets exist. `publish` cannot start without the environment's approval, and signing fails without the pair. | `gh api repos/1012905/DeepSeek-Reasonix-rs/actions/environments --jq '.environments[].name'`; `gh secret list \| grep MINISIGN` |
| P7 | Nothing restricts a tag push today: the repository has no ruleset and no tag protection, so anyone with write access can start a release. The workflow has no `workflow_dispatch`, so the tag is the only entry point, and P6's environment is where a person is required. | `gh api repos/1012905/DeepSeek-Reasonix-rs/rulesets --jq length` |

## 3. Steps

1. Write `release-notes/studio/X.Y.Z.md` (format in section 6) and set the version to `X.Y.Z` in the
   same commit, in the five identity files P3 names that carry it — the two live-sidecar pins spell
   it `studio-vX.Y.Z`. The sixth takes it as a key only: its digest is measured over a bootstrap
   GitHub has already published, so this commit cannot write it (`docs/UPDATE.md`). Write that entry
   as a declaration instead, then push it to `main`.
   - `Core/crates/serve/testdata/minisig/published-sc.json` gains a `studio-vX.Y.Z` entry carrying
     the bootstrap asset name and `"pending_publish"` set to that same tag, with no
     `blake2b_512_hex`. `cargo xtask release` accepts that shape for the line's own tag alone and
     prints the digest as owed.
   - Once the tag publishes, a later commit replaces the declaration with `blake2b_512_hex`, the
     `b2sum -l 512` over the published bootstrap. A declaration left on a superseded tag fails the
     bump that supersedes it, so an owed digest cannot pile up behind a moved pin.
2. Wait until P2 holds for that commit.
3. Tag the verified commit and push the tag:

   ```bash
   git fetch origin main
   SHA=$(git rev-parse origin/main)
   git tag studio-vX.Y.Z "$SHA"
   test "$(git rev-parse "studio-vX.Y.Z^{commit}")" = "$SHA"
   git push origin studio-vX.Y.Z
   ```

4. Watch the run, then approve the `publish` job when it waits at the environment gate:

   ```bash
   RUN=$(gh run list --workflow release-studio-tauri.yml --limit 1 --json databaseId --jq '.[0].databaseId')
   gh run watch "$RUN" --exit-status
   ```

Jobs in the run:

| Job | Does | Gate |
| --- | --- | --- |
| `resolve` | Rejects a tag that is not `studio-vMAJOR.MINOR.PATCH[-PRERELEASE]`, requires the tagged commit's `GUI/desktop-tauri/src-tauri/tauri.conf.json` to carry that same version, and requires `release-notes/studio/<version>.md` in that commit. Emits `tag`, `version`, `sha`, `candidate`. | fails the run on any of the three |
| `build` | Three legs, `fail-fast: false`: `darwin-arm64`, `windows-amd64`, `linux-amd64`. Each checks out the tagged commit, runs `pnpm -C GUI/desktop-tauri tauri build --bundles <bundles>` for its bundle set, and collects the output under the `ReasonixStudio-<os>-<arch>` names the updater resolves, refusing an empty one. The Windows leg also builds `reasonix-studio-bootstrap` and stops unless its `--build-info` names both the release version and the tagged commit. | none |
| `publish` | Downloads the three build artifacts by their exact names, minisigns and verifies every `ReasonixStudio-*` file against the key compiled into the client, renders the notes, writes `latest.json` and validates it, creates or repairs the tag release, commits `latest.json` to the channel branch, merges the rollback index onto that branch, then re-reads everything through the public raw address. | environment `studio-release` |

`publish` is the only job with `contents: write`, the only job that reads a secret, and the only job
behind an approval. The tag release therefore waits for a person; the build legs do not.

`build` produces these artifacts, and nothing else reaches the release:

| Leg | Bundles | Files collected |
| --- | --- | --- |
| `darwin-arm64` | `app,dmg` | `ReasonixStudio-darwin-arm64.dmg`, `.zip` |
| `windows-amd64` | `nsis` | `ReasonixStudio-windows-amd64-installer.exe`, `-bootstrap.exe` |
| `linux-amd64` | `deb,rpm,appimage` | `ReasonixStudio-linux-amd64.deb`, `.rpm`, `.AppImage` |

`notes.md` and `latest.json` are written after signing, so they ship unsigned; every package above has
its `.minisig`. The `studio-release` environment is a GitHub setting, not a file in this repository: its
deployment rule must admit the `studio-v*` tag or `publish` never starts.

The rollback index is the second document the channel serves, and `scripts/studio-versions-index.sh`
owns its whole read-modify-write, so the release and the withdrawal workflow drive one cycle rather
than two copies of it. `docs/UPDATE.md` states its schema and the client's use of it.

## 4. Verification

| ID | Expected | Command |
| --- | --- | --- |
| V1 | The tag release carries 16 assets: the seven packages, their seven `.minisig` files, `notes.md`, `latest.json`. A candidate is a prerelease; a stable tag is GitHub `latest` only while it is the highest stable tag of its own major line. | `gh release view studio-vX.Y.Z --json isPrerelease,assets --jq '.isPrerelease, (.assets \| length)'` |
| V2 | The channel branch carries `latest.json` and `studio-versions.json` and nothing else. It is a branch, so the release list carries no entry for it. | `gh api "repos/1012905/DeepSeek-Reasonix-rs/contents?ref=studio-update" --jq '.[].name'` |
| V3 | The channel manifest parses, names this version, and answers the three platform keys the client resolves: `windows-x86_64`, `darwin-arm64`, `linux-x86_64`. | `curl -fsSL https://raw.githubusercontent.com/1012905/DeepSeek-Reasonix-rs/studio-update/latest.json \| jq -r '.version, (.platforms \| keys[])'` |
| V4 | The rollback index lists this release first, under its own tag, with a `manifest` that points at that tag's `latest.json`. | `curl -fsSL https://raw.githubusercontent.com/1012905/DeepSeek-Reasonix-rs/studio-update/studio-versions.json \| jq -r '.versions[0] \| .version, .tag, .manifest'` |
| V5 | The retired Go client's index is still absent: `versions.json` answers 404 on the branch, so an old client stops at a read error instead of adopting the new application identifier. The run asserts this and fails if it does not hold. | `curl -sL -o /dev/null -w '%{http_code}\n' https://raw.githubusercontent.com/1012905/DeepSeek-Reasonix-rs/studio-update/versions.json` |
| V6 | A downloaded package verifies against the key embedded in the client. | `minisign -Vm ReasonixStudio-windows-amd64-installer.exe -P RWR/pYzg75IeRJDyhHJGLGwvQIXX/EbSusBykGrtLdLYSBL7SSzwCxPG` |
| V7 | The release body is the rendered notes for that version: R2's headings, one summary paragraph, and the items the note file held. Read it rather than trusting the exit code, because a number that names nothing in the released repository is a warning, not a failure (§6). | `gh release view studio-vX.Y.Z --json body --jq .body` |

V3, V4 and V5 are also the run's own post-publish self-check, fetched through the same public
address a client uses: a commit the contents API refused, or a CDN still serving the previous body,
fails the release rather than surfacing at the next client. V1, V2, V6 and V7 are the operator's
reading of the same published state.

Preview a rendered note before tagging: `GITHUB_REPOSITORY=1012905/DeepSeek-Reasonix-rs
node scripts/studio-release-notes.mjs release-notes/studio/X.Y.Z.md /tmp/notes.md`, with `GH_TOKEN` set
or `gh` authenticated. Omit the variable to see what the retired default answers instead (§6).

## 5. Recovery

| Symptom | Cause | Action |
| --- | --- | --- |
| No run appears for the tag. | GitHub did not schedule it, or the push did not carry the tag. | `gh run list --workflow release-studio-tauri.yml --limit 5`. If no run exists, delete and re-push the tag: `git push origin :refs/tags/studio-vX.Y.Z && git push origin studio-vX.Y.Z`. |
| A run ends in `startup_failure` with no jobs. | Runner outage. | Wait for the queue to drain, then rerun: `gh run rerun <run>`. |
| One build leg failed. | The legs are independent (`fail-fast: false`). | `gh run rerun <run> --failed`. The legs that succeeded keep their artifacts while they are retained; after retention expires, rerun the whole workflow. |
| `publish` waits and nothing happens. | The `studio-release` approval was never given, or the environment's deployment rule does not admit the tag. | Approve the job in the Actions UI, or fix the deployment rule and rerun. |
| `publish` failed after creating the tag release. | A later step in the same job. | `gh run rerun <run> --failed`. The publish steps are idempotent: the release is edited and its assets replaced with `--clobber`, a channel document whose committed bytes already match is skipped rather than recommitted, and the index merge keeps the entry a rerun would collide with instead of rewriting it. |
| The channel serves `latest.json` for this version but no index row. | `publish` failed between the catalog commit and the index merge, so a client can move forward but not back. | Rerun the failed `publish`; the merge step runs the same cycle again. |
| `raw.githubusercontent.com` answers 404 for both channel documents. | The `studio-update` branch does not exist yet: it is cut at the first publish, and nothing before that run served them either. | Publish one release through `release-studio-tauri.yml`; the catalog step creates the branch, and `bash scripts/studio-update-channel.sh exists` says when it is there. |
| The tag release body is missing or wrong. | Notes are read from the tagged commit, not from `main`'s head. | Fix the notes on `main`, then `gh release edit studio-vX.Y.Z --notes-file <rendered>`; a later release from the corrected commit publishes it properly. |
| The tag points at the wrong commit and `publish` has not run. | Tagging error. | `git push origin :refs/tags/studio-vX.Y.Z`, delete the local tag, restart at step 3. |
| The tag points at the wrong commit and `publish` has run. | Tagging error after release. | Do not move the tag. Withdraw the version below, or release the next one. |
| A published release must stop being offered. | Bad build. | `gh workflow run withdraw-studio-version.yml -f version=X.Y.Z -f reason="<why users see>"`. It demotes the release first, then removes its index row with the reason, so a withdrawn build cannot keep GitHub's `latest` badge while the catalog write is retried. A withdrawn release is refused at install; `docs/UPDATE.md` states where. |
| A withdrawal was wrong. | Operator error. | `gh workflow run withdraw-studio-version.yml -f version=X.Y.Z -f restore=true`. The row returns newest-first without its reason. |
| A withdrawal fails on a missing document. | The channel branch has no index yet, or the version is not in it. | Nothing to undo: publish one release through the index step first. The last remaining row cannot be withdrawn. |
| Two release or withdrawal runs are queued. | Both hold `studio-catalog`. | Wait. Neither cancels the other, and neither merges against the other's read. |

## 6. Release note format

File: `release-notes/studio/X.Y.Z.md`, the version without the tag's `studio-v`. Chinese first, then a
`---` line and the `<!-- lang:en -->` marker, then the same notes in English. The English part is read
by the Versions panel, not only by people. The `release-note` rule holds the group headings, the single
summary paragraph and the reference on every item; `doc-prose` holds the width.

| ID | Rule |
| --- | --- |
| R1 | The first line is a one-sentence summary. No other paragraph in the source file. |
| R2 | Group headings are `## 新增`, `## 变更`, `## 修复`, `## 移除`, `## 升级须知`, in that order, omitting empty ones; the English part uses `## New`, `## Changed`, `## Fixed`, `## Removed`, `## Upgrade notes`. No deeper heading. |
| R3 | One change is one list item, within 200 display columns — the release-note class budget in `docs/DOCS_STANDARD.md` §2. |
| R4 | Every item names its issue, pull request or commit: `#123`, a URL, or a 7-to-40-character hex id. |
| R5 | Describe what the user observes. The explanation belongs in the linked commit. |
| R6 | Do not write a contributor list: those headings belong to the renderer, which appends `## 贡献者` and `## Contributors` when a lookup resolves, and a `##` heading outside R2's set fails the gate. |

The published body is rendered, not copied. The renderer maps each reference like this, against the
repository named two paragraphs below:

| Reference | Rendered as |
| --- | --- |
| `#N`, a pull request | `#N by @author` |
| `#N`, an issue closed by merged pull requests | `#N fixed in #M by @author` |
| `#N`, an issue fixed by a direct push; a commit; a bot author | as written |
| `#N`, a discussion or no such number | as written, with a warning |

The repository owner and any login in `RELEASE_CREDIT_EXCLUDE` (comma separated) are treated like bots:
never named in an item or in the list. A lookup GitHub refuses, or cannot answer after retries, fails
`publish` with a `release_credits.*` code. A number that names nothing in the queried repository is
only a warning line, and the item publishes exactly as written.

The renderer asks about the repository the release runs on: the workflow's `Render version notes` step
sets `GITHUB_REPOSITORY`, and `scripts/studio-release-notes.mjs` passes it to the lookup, so the node
query and the owner exclusion are read from the same string — the owner excluded is the owner of the
repository the tag was pushed to.

Unset, `defaultRepository = esengine/DeepSeek-Reasonix` in `scripts/release-credits.mjs` answers: the
retired Go line, and the right target for previewing an old note file.

`studio-v1.0.0-alpha.6` and `studio-v1.0.0-alpha.7` both published with no `by @author` suffix and neither
contributor heading. That is the expected render, not a gap: every number those two notes cite is a pull
request of *this* repository, each one the owner's, so the rule above names nobody — as it names no bot.
Alpha.6 predates that wiring besides, so `#373` answered 404 where it was queried; nothing failed, which is
why the release is read back rather than trusted.

## 7. Reference

| Name | Kind | Used by |
| --- | --- | --- |
| `MINISIGN_PRIVATE_KEY`, `MINISIGN_PASSWORD` | repository secret | `publish` only; the detached signatures the updater verifies |
| `studio-release` | environment | `publish`; also required by `withdraw-studio-version.yml` |
| `RELEASE_CREDIT_EXCLUDE` | environment variable | read by the note renderer when a login must not be credited; the workflow does not set it |

| Published document | Written by | Content |
| --- | --- | --- |
| `studio-vX.Y.Z` release assets | `publish` | packages, their `.minisig` files, rendered `notes.md`, this release's own `latest.json` |
| `studio-update` branch → `latest.json` | `publish`, through `scripts/studio-update-channel.sh` | the channel pointer: the version to move forward to, per platform |
| `studio-update` branch → `studio-versions.json` | `publish`, then `withdraw-studio-version.yml` | the rollback index, newest first, with a `withdrawn` list |
| `studio-update` branch → `versions.json` | nobody | deliberately absent; the run fails unless it answers 404 |

The channel branch is an orphan cut at an empty tree, not a snapshot of `main`, and it is written
through the contents API: one commit per changed document, no tag, no release entry. The release list
therefore holds versions only — which is the whole reason the channel left the shape it had.

A write is not readable at the public address for as long as the edge caches the path:
`Cache-Control: max-age=300`, with no `Age`, where a document rewritten through the contents API
was still served in its previous form 186 seconds later across 24 probes, and the address flipped
at 236 to 248 seconds.

Those are one machine's observations on one day, not a property of the service: measured
2026-12-18 from the maintainer machine against the throwaway `studio-update-dryrun` branch of this
repository, which is where the transport was exercised end to end. Treat them as the size of the
window to budget, not as a limit the edge promises.

The same run recorded the other end of the window, on this repository's own channel and with the
shipped defaults and no override: a `verify` that returned green after 302 seconds, because the
entry it was waiting on was created near the start of the read.

The cache key is the path, so a cache-bust query does not defeat that wait —
`studio-update-channel.sh` reads the advertised freshness off the response and waits it out,
which is what the release's read-back does too:

- The wait is a wall-clock allowance (`CHANNEL_VERIFY_MAX_WAIT`, 420 s), not a probe count, and
  every stale answer buys another wait: an entry re-created inside the window would otherwise sit
  outside it, which is how the old once-per-run read lost a flip it had budgeted for.
- `CHANNEL_VERIFY_TRIES` is the backstop for a clock that stops moving, derived from that ceiling
  and the floor, and it is not the budget.
- An advertisement longer than that ceiling is clamped to it, and the clamp is said out loud: a
  `::warning::` names the freshness, the ceiling and `CHANNEL_VERIFY_MAX_WAIT` as the knob to
  raise. It stays a warning, because the read-back usually lands anyway and a slow edge is not a
  reason to fail a release — but a silent clamp is how an over-advertising mirror turns into a
  false red on every warm path.

The longer wait is an operational cost on top of a job ceiling. Both workflows hold the same
`studio-catalog` group with `cancel-in-progress: false`, so a withdrawal queued behind a publish
does not start until that job finishes.

A publish that waits out its windows holds the group roughly 15 minutes longer than the probe-count
budget it replaced: one 450 s window per channel read — the merge step's read-back, the index
cycle's own `verify`, the self-check's fanned reads — against the ~60 s twelve probes used to spend.

That queue is the feature, not the fault: nothing is cancelled and no run races another's read.
When a bad version has to come down now, cancel the in-progress publish in the Actions UI — its
channel writes land in the merge step, before any read-back runs — and the queued withdrawal
starts on the next tick. Re-publish afterwards if the release was meant to stand; the withdrawal
itself rolls nothing else back.

Redirects are refused, not followed, so a hop can never hand a probe a body from a host the
address guard did not check. Measured 2026-12-18, on the throwaway `studio-update-dryrun` branch
of this repository and on public repositories:

- A channel GET answers `HTTP/1.1 200`, reports `num_redirects=0` and `X-Cache: HIT`, carries no
  `Location`, and curl's `%{url_effective}` names the address that was asked.
- A wrong branch (`…/facebook/react/maIn/…`) answers `404` at that same address; a wrong
  repository (`…/Facebook/react/main/README.md`) answers `200` at it. Neither hops.
- The one `301` this host produces for these shapes is the plain `http://` one: measured again on
  2026-12-18, `http://…/studio-update/latest.json` answers `301` with
  `Location: https://…/studio-update/latest.json`, and with `--proto '=https'` curl answers
  `Protocol "http" is disabled` and reports status `000`, which every read here treats as a probe
  that never answered rather than as an absence.
- `ask_public` re-checks the effective address against the same rule the requested address was
  checked by, so both halves are guarded.
- A path segment is one name of letters, digits, dot, dash or underscore, with no `%`. Measured
  again on 2026-12-18, `…/studio-update/%2e%2e/main/README.md` answers `200` while curl reports its
  effective URL as `…/DeepSeek-Reasonix-rs/main/README.md`, and `…/studio-update/%2e%2e/../main/…`
  lands on `…/1012905/main/…` — a third repository path, in both cases off the branch with
  `num_redirects=0`. No prefix guard can see that collapse coming; a name that bans `%` never
  asks for it.

What the post-publish self-check attests, and what it does not:

- `latest.json` is compared byte for byte against the file this job published, and
  `studio-versions.json` against the committed bytes the same step captured with
  `studio-update-channel.sh fetch`. There is no mode that accepts whatever the address happens to
  serve, and no read that follows a hop.
- `versions.json` answers 404, so the retired Go client's installs cannot adopt this identifier.
- The branch is the one the shipped binary asks: the addresses the transport prints are compared
  against the constants lifted out of `Core/crates/serve/src/updater/manifest.rs` and `index.rs`.
- Not attested: that nobody wrote the branch between the capture and the probe. The merge step's
  own read-back covers the payload it published; this one covers the channel as it stood when the
  capture was taken. Neither attests to a signature, because the documents are unsigned — see the
  minisign paragraph below, which is the whole remaining integrity story.

Both channel documents are unsigned, and the `withdrawn` list lives on the branch it revokes
releases from, so the minisign key compiled into the client is the only control between a rewritten
channel and an install. Protect `studio-update` with a ruleset (`Settings → Rules → Rulesets`), or
the branch protection only `main` carries today: force-push and deletion blocked, and no tag of
that name — a tag answers the same raw segment, as `studio-update-catalog` still does.

### The index read is the only withdrawal enforcement on the client

`withdraw-studio-version.yml` demotes the release and rewrites `studio-versions.json`; it leaves
`latest.json` naming the pulled build on purpose, because the tag is immutable and a withdrawal does
not rewrite the channel pointer. The published channel therefore keeps advertising a release the
publisher took back, and the index is the document that says it came down.

Nothing else does. The minisign key proves who signed a bundle, never whether it was recalled, so the
read of that one document is the enforcement point — and a read that answers nothing used to be
reported as a read that cleared the release.

`Core/crates/serve/src/updater/mod.rs` reads that document as three answers rather than two, in the
same shape `scripts/studio-update-channel.sh` keeps `absent` apart from a request that never answered:

- **Listed** — a document was read, fresh or from a copy held no longer than `INDEX_STALE_AFTER`. Its
  `withdrawn` list is the channel's answer, and a release the index does not carry may still resolve
  through `latest.json`.
- **NotListed** — the address answered 404, so the branch publishes no index. Absence is knowledge, and
  every channel that has never withdrawn a release sits here.
- **Unknown** — the fetch failed, or the body is not an index, and no held copy inside the bound
  answered for it. Whether the release was pulled is open, so it is not installed: `/update/install`
  answers 503 `update.withdrawal_unconfirmed`, the pipeline refuses again before the swap, and the
  version panel keeps its rows under that same code instead of reporting them as checked.

The bound is 900 s: `CATALOG_TTL`'s 600 s plus the 300 s edge cache above. A copy that age is already
the oldest one a healthy read returns, so admitting it gives up no visibility the channel does not
give up on its own, and a copy past it is a guess about a document nobody has re-read — which is not a
basis for installing a build.

Two things the fail-closed does not claim:

- A 404 on `studio-versions.json` reads as "no withdrawal recorded", so deleting that document, or the
  branch, un-refuses every pulled release. The ruleset above is what covers it; the client cannot.
- An unconfirmed read does not make the panel forget the release. The rows, the running build and the
  channel's own version stay, because they are news about this machine; `errCode` is what says the
  withdrawal list behind them was not consulted.

### Platform keys

`latest.json` keys `platforms` as `windows-x86_64`, `darwin-arm64`, `linux-x86_64`, mapped from the
artifact names by `scripts/studio-update-manifest.mjs`; the running kernel resolves its own platform to
the same keys (`Core/crates/serve/src/updater/manifest.rs`). The key is the binary's own architecture,
not the machine's.

- Each key names exactly one artifact, and the script pairs key to file through a written table rather
  than a platform-suffix match: a leg ships several bundles under one suffix, so a suffix match would
  let directory order decide what every client on that platform downloads.
- The table names what `studio-v1.0.0-alpha.6` already served — the macOS `.zip`, the Windows
  `-installer.exe`, the `.rpm`. A platform whose package is missing, or which two files answer, fails
  the job rather than shipping a catalog that cannot update anyone on it.
- The `-bootstrap.exe` carries the same Windows suffix and rides the same signing loop, so a Windows
  entry naming it is a wrong manifest, not a different channel.
- There is no `native_packages` map, no `deltas`, and no per-format key in this schema, so nothing here
  chooses a package manager for the client. A release with no entry for the running platform is refused
  as `update.no_package`.
- `scripts/validate-studio-update-manifest.mjs` is the shape check the run executes twice: once on the
  generated file before publishing, once on the copy fetched back from the channel.

No workflow here reaches the signing and channel machinery the Go line ran: there is no Certum
Authenticode leg, no R2 mirror, no npm or Homebrew publication, and no website dispatch in
`release-studio-tauri.yml`.

Several scripts that served those steps are still in `scripts/` (`sign-certum.ps1`,
`windows-signing-lib.ps1`, `install-smoke.ps1`, `verify-linux-package.sh`, `linux-install-smoke.sh`
among them). Nothing in this repository's pipeline calls them, so running them is not part of releasing.
