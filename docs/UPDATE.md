---
owner: @SivanCola
backup: @esengine
status: active
reviewed: 2026-12-19
---

# Auto-update

The desktop Studio client can check a fixed update channel, verify a
downloaded artifact, stage it, and swap the active copy over a verified
backup. This document covers the security boundaries, the HTTP surface, the
release pipeline, and the split between the Rust client's catalog and the
retired Go client's index.

## Scope and rollout

- Auto-update is on by default, but it only applies to the Rust client from
  this release onward.
- The jump from the retired Go-kernel builds to the `1.0.0-alpha.1` Rust release
  stays manual: the application identifier changed, so an automatic upgrade
  would install a second application rather than replace the first. The legacy
  installs that migration names are `0.3.0` and `0.9.0`, both of which still ran
  the Go kernel (`GUI/apps/reasonix-studio-bootstrap/src/main.rs`).
- The refactor line publishes `1.0.0-alpha.N` and no `1.0.0` stable until it is
  ready. The releases formerly numbered `1.0.0` to `1.0.3` are now
  `1.0.0-alpha.1` to `1.0.0-alpha.4`; an install still reporting a retired
  number compares as its alpha twin, so it is offered the next alpha.
- The first check runs about 30 seconds after startup (after the first
  screen), then repeats on a 6-hour interval. Both are fixed by
  `UpdaterConfig::production`, which is the only config the host builds.
- The launch passes `desktop.check_updates` to the updater it builds
  (`build_host_updater` in `Core/crates/assembly/src/host.rs`), so the switch is
  the config's own value: off means the loop issues no request and no update
  prompt follows. A change made in the settings page reaches the running
  process at the next launch, because nothing in this tree calls
  `Updater::set_auto_update` while one is up.
- The switch and the mode answer different questions and neither implies the
  other: the switch is whether the kernel asks the catalog at all, the mode is
  what the window does with an answer it was given.
- There is no telemetry and no third-party update source. Network access for
  updates follows the system proxy settings.

## Update source and trust boundary

The Rust client reads two documents, both committed to one fixed channel branch
named `studio-update`:

```
https://raw.githubusercontent.com/1012905/DeepSeek-Reasonix-rs/studio-update/latest.json
https://raw.githubusercontent.com/1012905/DeepSeek-Reasonix-rs/studio-update/studio-versions.json
```

`latest.json` answers which version to move forward to; `studio-versions.json`
is the rollback index, the published history the version panel lists and the only
route a Rust install has back to an older release. The kernel reads both: the
index is `Core/crates/serve/src/updater/index.rs`, and the channel pointer is
`Core/crates/serve/src/updater/manifest.rs`.

The edge serving those paths caches each one for the freshness it advertises —
`Cache-Control: max-age=300` today, measured 2026-12-18 — and the cache key is
the path, so a query string is not what gets a client a fresh answer.

A release that overwrites `latest.json` is therefore not served by the public
address for up to that long; publishing waits the window out rather than trying
to bust it. The 236–248 s figure is a maintainer-machine observation of
2026-12-18 against the throwaway `studio-update-dryrun` branch, recorded in
`docs/STUDIO_RELEASE.md`. A check made inside the window sees
the previous document, which is the same answer the release before this one
gave.

Both addresses are compiled in as constants (`CATALOG_URL`, `INDEX_URL`): a build
asks exactly the address it was built against, and nothing at runtime redirects
it elsewhere.

The index read answers three ways, because a failure and an absence are different facts
and only one of them licenses an install. An index the channel does not carry — the
origin answered `404` — is an absence, and an absence is as much knowledge as an empty
withdrawal list: the panel states the rows the channel manifest alone can prove, the
running build and the build the channel points at.

An unreachable host or a body that will not parse is not an absence. Unless this process
already read the document and holds it inside `INDEX_STALE_AFTER`, the read establishes
only that it failed, and whether the release was pulled stays open.

A move named against that release is therefore refused rather than installed on the
assumption that it is still listed, and the hub reports the read as unconfirmed under
`update.withdrawal_unconfirmed`. That identity claims nothing about the publisher's
intent: it is this machine's read that failed, not the release that was taken back.

A readable index overrides the channel pointer for `latest`, so a release the
publisher has not recorded, or has pulled, is never offered as the newest build.
Both documents are read under one JSON body bound of 256 KiB
(`CATALOG_CAP`), so a truncated or oversized body is an unreadable index rather
than a panel that renders half a history.

That is a fixed channel **branch**, not GitHub's `latest` release: a prerelease
never takes the `latest` slot, so a line that publishes only `1.0.0-alpha.N`
would otherwise leave the client with no catalog it can reach. The branch carries
those two documents and nothing else; it is not a release, so it holds no slot in
the release list and no reader mistakes it for a version.

The channel moved onto the branch off a release named `studio-update-catalog` whose
only assets were these two documents — a release with no download and no note is
indistinguishable from a version, and the maintainer deleted it. The move changed the
address every client asks, so `docs/blockers.md` B24 records what it costs: a build
installed from `studio-v1.0.0-alpha.1` through `alpha.7` carries the old address
compiled in and reaches neither document any more.

Artifact URLs are dialed only when their host is on the allow-list:

- `github.com`
- `raw.githubusercontent.com`
- `objects.githubusercontent.com`
- `release-assets.githubusercontent.com`

Everything else is refused at the boundary before bytes are read. Plain HTTP
is rejected except for an explicit loopback drill mode that production never
enables.

### Redirect policy

GitHub answers a release asset with a redirect to a signed host — a per-version
download lands on `release-assets.githubusercontent.com` after one hop — so the
update client follows a chain rather than failing on the first 302. The two channel
documents answer directly from `raw.githubusercontent.com` and take no hop. Every
hop is re-checked; it is never trusted because the request before it was allowed.

- At most 3 hops. A longer chain fails as `update.redirect_refused`, and a
  client that stops at the bound has read no body from the fourth URL.
- Each hop re-reads the same host allow-list and still requires HTTPS with no
  credentials and no port, so a redirect cannot reach a host, scheme, or port
  the catalog URL could not.
- A `Location` that is missing, unparseable, or relative to the base directory
  is refused with its own reason. An absolute URL and a server path are joined
  as written.
- A chain that returns to a URL it already requested is reported as a loop,
  which is a different answer from the hop bound.
- `If-None-Match` is dropped when a hop changes host: a conditional header
  describes the body the answered host holds, and carrying it elsewhere can
  return 304 for bytes no fetch in the chain ever had.
- A drill mirror may redirect only to itself, because its address is plain HTTP
  on a port and no release host is.
- A refusal names the reason and never quotes the target: a GitHub `Location`
  carries a signed query, and that query is a bearer credential while it holds.

Only this update client follows redirects. No other outbound path in the
kernel changed.

### Verification order

An artifact is trusted only after all of these hold:

1. **SHA-256** matches the digest recorded in the catalog. A mismatch
   refuses the install.
2. **minisign signature** verifies against the release public key embedded
   in the client. Each leg refuses the install on its own:
   - The artifact leg is Ed25519 over the downloaded bytes, or over their
     BLAKE2b-512 digest in the prehashed format — see 4 for which is which.
   - The global leg is Ed25519 over the artifact signature followed by the
     trusted comment **without** its `trusted comment: ` label. Leaving the
     label on was the bug that made every published release unverifiable.
   - A wrong key id is refused before either leg runs, so a rotation that
     updates one constant and not the other fails closed.
   - Both legs are pinned against a signature a real `minisign` produced,
     committed under `Core/crates/serve/testdata/minisig/`; the release job
     runs that fixture, so our verifier cannot drift from minisign and stay
     green.
   - The prehashed leg is pinned to one published release by its sidecar and the
     artifact's BLAKE2b-512 digest, both committed. The artifact is not: a build
     product of 502,272 bytes is permanent clone weight, and a prehash minisign
     did not write cannot verify, so nothing is given up.
   - Each committed digest is recorded in `published-sc.json` under the release tag
     it was measured from — `b2sum -l 512` over the published asset, append-only — and
     `cargo xtask release` requires that tag's entry to be in one state: a digest, or
     `pending_publish` naming that same tag and no digest. The declaration is taken for
     the line's own tag only, so one on a superseded tag fails the next bump, and a
     clean run prints the owed digest. The live leg resolves it from its dispatched tag.
3. **The signature names this artifact.** The trusted comment carries
   `file:<basename>`, and the install refuses a signature recorded for any
   other name, so one release's signature cannot stand in for a different
   asset. A comment with no `file:` field is refused too; the release signer
   always writes one.
4. **Both** Ed25519 formats minisign writes are accepted. They differ in one
   place only — what the artifact leg signs:
   - `minisign -S` writes the **HashEdDSA** format by default: algorithm
     `4445`, signed over the artifact's 64-byte unkeyed BLAKE2b-512 digest.
     Every published Studio release carries it, so this is the format an
     update has to take.
   - The classic **EdDSA** format — `6445` — signs the bytes themselves. It
     stays accepted because the registry's signer lives in another repository
     and the CI fixtures are written in that format.
   - The prehash is BLAKE2b-512, not RFC 8032's SHA-512 `Ed25519ph` padding:
     only that construction is what a published signature satisfies.
   - The global leg is plain Ed25519 over the same bytes in both formats, and
     any other algorithm code is refused before either leg runs.
5. **Size** is bounded: the catalog's size claim is enforced, and a hard
   cap stops oversized downloads regardless of what the catalog says.
6. The download honors a stall timeout and a cancel flag; a cancelled move
   removes whatever it staged, leaving no half package behind.

There is no bypass for a failed signature check. The minisign **private**
key exists only as a CI secret; this repository embeds only its public half.
If the signing secret were unavailable, a release would fail signing rather
than ship an unverifiable artifact.

### Install and rollback model

- A verified artifact lands in `staging/`, the active copy moves to
  `backup/`, and the staged copy takes the active slot. The previous copy is
  retained for rollback.
- A failed apply rolls the backup copy back. The previous version is never
  deleted by a failed update.
- A downgrade is refused unless the caller explicitly asks for a rollback.
- A named target resolves through the index to **that release's own**
  `latest.json`, which never moves, so a rollback earns every digest and
  signature check a forward update does. Only the build the channel manifest
  published resolves without an index row, and only once the index has answered as
  a document or as absent; a release a read index names in neither of its lists is
  refused as `update.not_published`.
- That per-version `latest.json` is therefore reachable only through an index the
  client can read — it is no fallback for a build whose channel address has
  moved. The one grace a failed read gets is an in-process copy of a document
  this process already read, held for the 900 s `INDEX_STALE_AFTER` and gone at
  the next launch; past that bound the read is answered as unconfirmed rather
  than granted.
- The 900 s figure is `CATALOG_TTL`'s 600 s plus the 300 s `raw.githubusercontent`
  edge cache a published write has to clear. The oldest copy the bound admits is
  therefore one a healthy read already hands back, so admitting it costs no
  freshness the channel does not already give up; admitting an older copy would be
  installing a build on a guess about a document nobody has re-read.
- A release the index marks withdrawn is refused twice: at `/update/install`
  before any byte is downloaded, and again by the resolution step so the
  pipeline cannot be raced past it.
- An index that answered nothing refuses the same move under its own identity, and
  the two are kept apart because the claims differ: `409 update.withdrawn` is the
  publisher's decision, which no retry undoes, while `503 update.withdrawal_unconfirmed`
  is a condition of this machine's read, which a later attempt can clear.
- Staging, the backup copy, and install slots live under an `updates/`
  directory beside the application the shell states; the updater never writes
  to the old `~/.reasonix` location.
- Paths are derived at runtime from the stated application (`-studio-app`)
  rather than hard-coded install directories or executable names.

### The held release

- The hold is `desktop.pinned_version` in the user config, not updater state, so
  it survives a reinstall and stays editable (`Core/crates/serve/src/updater/pin.rs`).
- `POST /studio/pin` writes it and answers `204`; an empty `version` is the value
  that releases the hold and returns the machine to following the channel. No
  check that the named release exists runs there — a hold is a request about a
  build, not a claim about the catalog.
- The version hub answers `pinned` and `stalePin`, judged **before** any catalog
  read, so a machine that cannot reach the channel still sees the hold it was
  given. A hold naming a build other than the one running is stale, and a stale
  hold resumes updates rather than suppressing them forever.
- A stale hold is dropped at the next launch by the host (`release_stale_pin` in
  `Core/crates/assembly/src/host.rs`). A build that is not a published release —
  a source build — proves nothing about its own hold and keeps it.
- A version move carries the hold with it (`Updater::run_install`): a rollback
  writes the release it landed on, so nothing offers the build just fled; a
  forward move clears the hold, because the channel is what the machine follows
  from there; a move that earns the hold the file already carries writes nothing.
- The write happens at the swap and nowhere earlier. A hold the config refuses
  stops the move with `update.hold_refused` rather than landing a build nobody
  chose, and a swap that fails puts the prior hold back.

### The update mode

- The mode is `desktop.update_mode` in the user config — `manual`, `notify`, or
  `download` — and it is user-scope alone: a project file cannot carry it, so the
  user config is the whole authority for the read and no catalog or network
  answer belongs in it (`Core/crates/serve/src/updater/mode.rs`).
- `GET /studio/update-mode` answers that file and nothing else. Nobody chose and
  a hand-edited value outside the three both read back `notify`; a config the
  kernel cannot parse reads `manual`, because an unreadable file must never turn
  background work on.
- `POST /studio/update-mode` writes through the one mutator that refuses a mode
  this build does not offer — `studio.update_mode_invalid`, with nothing written —
  and answers the value the file reads now rather than the one the caller sent. A
  config that needs repairing is never overwritten with recovered defaults.
- The window acts on the mode; the kernel stores it. `updatewatch.ts` reads it on
  each of its own cycles (60 s after launch, then a day, backing off on a
  failure): `manual` clears any mark and asks nothing, `notify` reads the hub and
  remembers a newer release, `download` additionally starts the same download the
  version panel starts and watches it to verified. No mode installs or restarts
  anything; the restart stays a call the person makes.

## HTTP surface

The host injects the updater into the hub router; the frontend calls these
routes from `GUI/desktop-tauri/src/port/sse.ts`.

| Method | Path | Purpose |
| --- | --- | --- |
| GET | `/studio/versions` | Version hub: the running build, the hold and whether it is stale, `latest`, whether a newer build exists, the published history, and a withdrawal of the running build; when the index answered nothing, `err` and `errCode` carry `update.withdrawal_unconfirmed` rather than the withdrawal list staying silently empty. The hub answers fresh on every call — the hold is read per request, never from a cached copy — while the two documents behind it are cached upstream with their own `ETag` (`If-None-Match`) for their TTL. |
| GET | `/studio/versions/{version}/notes` | Release notes for one published version: the index names each release's own notes asset, so a history row reads the notes it published. |
| POST | `/studio/pin` | Hold this machine on a release, or release the hold with an empty `version`. Answers `204`. Body `{version}`. |
| GET | `/studio/update-mode` | What this machine does about a newer release on its own: `{mode}` read from the user config alone, so a machine with no choice stored still answers. |
| POST | `/studio/update-mode` | Record the mode and answer what the file reads now. Body `{mode}`. A mode outside the three is refused and writes nothing. |
| POST | `/update/install` | Start a background install for a version. Body `{version, rollback?}`. Answers `202` once the move is under way. |
| GET | `/update/install` | Poll progress: phase, bytes received/total, failure code and detail. |
| POST | `/update/cancel` | Stop the running download and clean staging. Body `{version}`. |
| POST | `/update/restart` | Restart into the verified release once the user allows it. Body `{version, force?}`. The client does not restart silently; with a turn in flight it waits for the turn to finish. |
| POST | `/update/health` | Report the running version and the last recorded outcome. |

Failure codes ride the typed refusal envelope so the panel can classify
the cause instead of showing a generic "version information unavailable".
The update family is:

- `update.catalog_unreachable` and `update.catalog_tls_untrusted` for the channel read,
  `update.download_failed` (including a stalled connection), `update.too_large`,
  `update.redirect_refused` and `update.host_rejected` for the artifact.
- `update.signature_invalid` for a digest or signature that does not hold,
  `update.disk` for a write that will not land, and `update.no_package` for a
  release with no build for this platform.
- `update.install_running`, `update.install_rejected`, `update.nothing_to_cancel`,
  `update.nothing_ready`, `update.installer_failed` and `update.cancelled` for the
  move itself, `studio.pin_rejected` for a hold that did not land, and
  `studio.update_mode_invalid` plus `studio.update_mode_save_failed` for a mode
  that did not.
- A config that needs repairing is refused as `config.unparsed` with its `path`,
  the same identity every other config write uses for that condition.

The index read adds five:

- `update.withdrawn` when the publisher pulled the named release, and
  `update.withdrawal_unconfirmed` when the index answered nothing for it — no document
  read now and no copy held inside `INDEX_STALE_AFTER` — so the move is refused without
  any claim that the release was pulled.
- `update.not_published` when an index that did answer names the release in neither of
  its lists and the channel does not point at it, and `update.manifest_mismatch` when
  its row's manifest describes another release.
- `update.hold_refused` when a move cannot write the hold that has to travel with it.

Where the channel manifest cannot be read either, the failure stays the transport one
it already was: an unreachable channel and a silent index are one condition, and the
advice for a channel nobody can reach is not a withdrawal question.

## Release pipeline

`.github/workflows/release-studio-tauri.yml` runs on a `studio-v*` tag. Three jobs
follow, and the whole workflow holds the `studio-catalog` concurrency group with no
cancellation, because the channel is one branch two workflows commit to:

- `resolve` rejects a tag that is not `studio-vMAJOR.MINOR.PATCH[-PRERELEASE]`, requires
  `GUI/desktop-tauri/src-tauri/tauri.conf.json` in the tagged commit to carry that same
  version, and requires `release-notes/studio/<version>.md` to exist there. A semver
  prerelease segment is what makes the release a candidate.
- `build` compiles the Tauri shell on three legs — `darwin-arm64`, `windows-amd64`,
  `linux-amd64` — and collects each bundle under the `ReasonixStudio-<os>-<arch>` name the
  updater resolves. The Windows leg also builds `reasonix-studio-bootstrap` and stops the
  release unless its compiled-in `--build-info` names the tagged version and commit.
- `publish` is the only job with `contents: write` and the only one reading the minisign
  secrets, it sits behind the `studio-release` environment for owner approval, and it
  downloads each build by its exact artifact name rather than by a pattern.

That job signs every `ReasonixStudio-*` file with minisign and verifies each signature
against the public key compiled into the client, then generates the catalog — so
`notes.md` and `latest.json` are written after signing and ship unsigned. Every published
release tag therefore carries the artifacts, their `.minisig` files, `notes.md`, and its own
`latest.json`.

- `scripts/studio-update-manifest.mjs` walks the signed artifacts, computes
  each SHA-256, reads its `.minisig` — a named artifact with no signature stops the job —
  and writes one `latest.json` entry per platform key, in the frozen schema:

  ```json
  {
    "version": "1.0.0-alpha.4",
    "notes": "https://github.com/1012905/DeepSeek-Reasonix-rs/releases/download/studio-v1.0.0-alpha.4/notes.md",
    "pub_date": "2026-12-07T00:00:00Z",
    "platforms": {
      "windows-x86_64": {
        "url": "https://github.com/1012905/DeepSeek-Reasonix-rs/releases/download/studio-v1.0.0-alpha.4/ReasonixStudio-windows-amd64-installer.exe",
        "sha256": "<64-hex>",
        "signature": "https://github.com/1012905/DeepSeek-Reasonix-rs/releases/download/studio-v1.0.0-alpha.4/ReasonixStudio-windows-amd64-installer.exe.minisig",
        "size": 0
      }
    }
  }
  ```

  The platform key stays `windows-x86_64`; the artifact file name is read
  from the actual built product rather than hard-coded.
- `scripts/validate-studio-update-manifest.mjs` parses the catalog, asserts
  the version matches the release tag, and checks every platform entry has a
  URL, digest, signature, and positive size. The job fails before publishing
  if any check does not hold.

The release tag takes the ranking `scripts/studio-release-flags.sh` decides from the
repository's `studio-v*` tags: a candidate is a prerelease and never `latest`, and a stable
tag is `latest` only while it is the highest stable tag of its own major line. The channel
branch answers the client instead: it takes `latest.json` first and the rollback index
after it, one commit per changed document through the contents API, and it publishes no
release and carries no artifact.

A post-publish self-check re-reads every published document through the same public
address a client fetches, so a write GitHub refused or rewrote stops the release:

- The channel's `latest.json` is the bytes this job published, byte for byte — the read is
  `studio-update-channel.sh pull`, which has no mode that accepts whatever the address serves —
  and it parses to the release version.
- The channel's `studio-versions.json` is compared the same way, against the committed bytes the
  step captures with `studio-update-channel.sh fetch`, and then parses, lists the release just
  published, carries its `manifest` under that release's own tag, and stays newest-first.
- `versions.json` on the channel returns `404`.
- Neither read follows a redirect: the transport asks with `--proto '=https' --max-redirs 0`, and
  it re-checks the address curl reports as effective against the same branch rule, so a hop can
  never attest to a body this channel's path did not serve.
- What the read-back waits is the freshness the response advertises, up to a wall-clock allowance:
  measured at `max-age=300` with the address flipping at 236 to 248 seconds, in the
  maintainer-machine series of 2026-12-18 against the throwaway `studio-update-dryrun` branch.

That is what the check proves, and its limit is stated in `docs/STUDIO_RELEASE.md`: it attests that
the public address serves the bytes this branch held when they were captured, not that nobody wrote
the branch afterwards, and it attests no signature — the documents are unsigned, and the minisign
key compiled into the client carries the rest.

## The rollback index the release job publishes

The index is written after the channel carries `latest.json`, in the same job:

- `scripts/studio-versions-index.sh merge` owns the whole read-modify-write. It
  reads the branch's committed `studio-versions.json` when that document already
  exists, merges this release through `scripts/update-versions-index.sh` using the
  release's GitHub `publishedAt` and its `notes.md` asset — a release with no
  notes asset enters with no `notes` field — validates the merged body, commits
  it in place, then re-reads what the channel now serves.
- An absent document is the first release of the line, never an error. A body that
  does not parse is an error: starting over silently is exactly how published
  history is lost, so the job stops instead. A read that fails for any reason other
  than 404 is an error too, so an API outage cannot be mistaken for a first run.
- `scripts/validate-studio-versions-index.mjs` is the single shape check, run on
  the body before the commit and again on the copy fetched back from the channel.
- `withdraw` and `restore` are the same script's other two modes over
  `scripts/withdraw-version.sh`: withdrawing demands a reason and records it,
  restoring clears the record and puts the row back. Both re-read the channel and
  fail unless the published body says what the run claimed to do.
- A withdrawal that stops between the release demotion and the channel write is the one failure
  this workflow must not leave ambiguous, so it prints the exact commands to resume from:
  `bash scripts/studio-versions-index.sh withdraw <version> "<reason>"`, then the re-verify pair —
  fetch the committed document through `scripts/studio-update-channel.sh fetch` and run the index
  validator over it. Those are the commands the job would have run next, not a summary of them.
- Both writers — the release job and `withdraw-studio-version.yml` — hold the
  `studio-catalog` concurrency group, so neither can merge against the other's
  read.

## The three catalog files and which client reads which

Two update clients exist in this project's history, and three files answer them:

- **The Rust client** reads `latest.json` on the `studio-update` branch for the version to
  move forward to, and `studio-versions.json` beside it for the releases it may go back to.
- **The retired Go client** reads one constant — `https://dl.reasonix.io/studio/versions.json`,
  set in the Go tree's `internal/platform/update/hub.go` — an index of published versions
  and the manifest of each. That index was the old line's upgrade and rollback directory;
  the tags that line published run through `studio-v2.61.0`.

`studio-versions.json` is that same index, under a name no Go client asks for:

```json
{"schemaVersion": 1, "updatedAt": "2026-12-13T09:08:07Z",
 "versions": [{"version": "v2.40.0", "tag": "studio-v2.40.0", "channel": "stable",
               "publishedAt": "2026-12-13T09:08:07Z",
               "manifest": ".../releases/download/studio-v2.40.0/latest.json",
               "notes": ".../releases/download/studio-v2.40.0/notes.md"}],
 "withdrawn": [{"version": "v2.36.0", "tag": "studio-v2.36.0", "channel": "stable",
                "publishedAt": "2026-11-30T08:00:00Z",
                "manifest": ".../releases/download/studio-v2.36.0/latest.json",
                "reason": "...", "withdrawnAt": "..."}]}
```

- `schemaVersion` stays `1`, and a reader tolerates a newer one plus unknown fields. A row's
  `version` carries the tag's leading `v` while the channel manifest's does not; the client
  compares the two after normalizing it.
- `versions` is newest first and capped at `KEEP` rows (20 by default). An entry
  carries no asset URLs or signatures: its `manifest` is that tag's own
  `latest.json`, so a rollback verifies through the path a forward update uses.
- `channel` records how the release ranked when it was published — `stable`, or
  `candidate` for a semver prerelease — taken from the rule
  `scripts/studio-release-flags.sh` applies to GitHub's release flags.
- A withdrawn release leaves `versions` and keeps its whole row in `withdrawn` with
  a reason, so a client that predates the field simply stops being offered it. The last
  remaining release cannot be withdrawn, and a restore puts the row back without its reason.
- Merging is additive: `scripts/update-versions-index.sh` never rewrites an entry a
  rerun would collide with and never re-lists a withdrawn version. Restoring one is
  `withdraw-studio-version.yml` with `restore` set.

Neither reader filters on `channel`: the field is parsed and never consulted when deciding
what to offer or what to move back to. A value there cannot shield a client from an entry,
so it is a record, not a selector.

Why `versions.json` stays unpublished, deliberately and permanently:

- If this Rust release were listed there, an old client would be offered the upgrade.
- The application identifier changed. That upgrade would install a second
  application instead of replacing the first.
- The line therefore publishes no `versions.json` at all, on a release or on the
  channel branch. `studio-versions.json` is a distinct document and is unreachable
  to a Go client.
- An old client that cannot read its index stops at a read error; it is
  never guided onto the new identifier.
- The post-publish self-check holds that `versions.json` on the channel branch answers
  `404`, so a reader or a runbook that claims the file exists is contradicted by a failing
  release, not by a sentence here. The guarantee moved off the release path onto the branch
  path; it did not weaken.

One run writes one release and one branch: the new `studio-vX.Y.Z` tag, carrying its
artifacts, signatures, notes and its own `latest.json`, and the two channel documents
committed to `studio-update`. No other published release is edited, so the old line's
releases keep the assets they shipped with. Those two documents are unsigned, so branch
protection on `studio-update` is a precondition of that write: `docs/STUDIO_RELEASE.md` §7
states what it must block.

### Restoring old-client upgrades later

To support the Go build again later:

- Restore a `versions.json` index listing only versions the old client may
  reach.
- Point each entry's `manifest` at that tag's own `latest.json`.
- Keep the channel field as a non-filtering record.
- Add a CI assertion that the index never lists a release the old client
  must not adopt.

## Boundaries of this change

- The end-to-end drill in this branch used a throwaway minisign keypair
  against a local static mirror; the private key stayed in a temporary
  directory and was not committed. A real signed-asset install through the
  GitHub release path has not been exercised in this PR.
- The production host builds the `Updater` in `prepare` and injects it into
  `RouterConfig.updater`. The update routes mount only for a launch that
  stated its build, its application, and that application's process
  (docs/contracts/host.md §6.6).
- A launch that stated less owns no updater and registers no update route.
  The install root is the stated application's directory
  (`<install-dir>/updates`); no install directory or executable name is
  hard-coded.
- The background checker runs one check 30 s after startup, then every 6 h, both
  fixed by `UpdaterConfig::production` — the only config the host builds. The
  master switch is `desktop.check_updates` read at the launch that builds the
  updater; when off, the loop issues no request. No setting changes the interval,
  and the toggle reaches a process already running only at its next launch.
- Offline or missing-asset answers still carry the running version plus a
  structured reason; the panel does not degrade to a "no install" state.
- The successor-process relaunch boundary is owned by the desktop shell. The
  Rust kernel records the pending relaunch; the shell starts the successor
  from the current executable path, without hard-coding an executable name.
- Delta updates are not implemented here; every verified move stages the
  full artifact.
