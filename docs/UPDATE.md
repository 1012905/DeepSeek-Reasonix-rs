---
owner: @SivanCola
backup: @esengine
status: active
reviewed: 2026-12-11
---

# Auto-update

The desktop Studio client can check a fixed release catalog, verify a
downloaded artifact, stage it, and swap the active copy over a verified
backup. This document covers the security boundaries, the HTTP surface, the
release pipeline, and the split between the Rust client's catalog and the
retired Go client's index.

## Scope and rollout

- Auto-update is on by default, but it only applies to the Rust client from
  this release onward.
- The jump from the retired `0.3.0` Go build to the `1.0.0-alpha.1` Rust release stays manual: the
  application identifier changed, so an automatic upgrade would install a
  second application rather than replace the first.
- The refactor line publishes `1.0.0-alpha.N` and no `1.0.0` stable until it is
  ready. The releases formerly numbered `1.0.0` to `1.0.3` are now
  `1.0.0-alpha.1` to `1.0.0-alpha.4`; an install still reporting a retired
  number compares as its alpha twin, so it is offered the next alpha.
- The first check runs about 30 seconds after startup (after the first
  screen), then repeats on a 6-hour interval.
- The interval can be changed or the checker turned off in settings. When
  auto-update is disabled, the updater makes no background requests and shows
  no update prompt.
- There is no telemetry and no third-party update source. Network access for
  updates follows the system proxy settings.

## Update source and trust boundary

The Rust client reads two assets, both on one fixed channel release:

```
https://github.com/1012905/DeepSeek-Reasonix-rs/releases/download/studio-update-catalog/latest.json
https://github.com/1012905/DeepSeek-Reasonix-rs/releases/download/studio-update-catalog/studio-versions.json
```

`latest.json` answers which version to move forward to; `studio-versions.json`
is the rollback index, the list of releases this client may move back to.

That is a fixed channel release, not GitHub's `latest`: a prerelease never
takes the `latest` slot, so a line that publishes only `1.0.0-alpha.N` would
otherwise leave the client with no catalog it can reach. The channel release
carries those two assets and nothing else, and is never marked latest.

Artifact URLs are dialed only when their host is on the allow-list:

- `github.com`
- `objects.githubusercontent.com`
- `release-assets.githubusercontent.com`

Everything else is refused at the boundary before bytes are read. Plain HTTP
is rejected except for an explicit loopback drill mode that production never
enables.

### Redirect policy

GitHub answers a release asset with a redirect to a signed host, so the update
client follows a chain rather than failing on the first 302. Every hop is
re-checked; it is never trusted because the request before it was allowed.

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
   in the client. A missing signature, a wrong key id, a tampered artifact,
   or a bad signature all refuse the install. The HashEdDSA prehash
   algorithm is not supported and is refused rather than faked.
3. **Size** is bounded: the catalog's size claim is enforced, and a hard
   cap stops oversized downloads regardless of what the catalog says.
4. The download honors a stall timeout and a cancel flag; a cancelled move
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
- Staging, the backup copy, and install slots live under an `updates/`
  directory beside the application the shell states; the updater never writes
  to the old `~/.reasonix` location.
- Paths are derived at runtime from the stated application (`-studio-app`)
  rather than hard-coded install directories or executable names.

## HTTP surface

The host injects the updater into the hub router; the frontend calls these
routes from `gui/desktop-tauri/src/port/sse.ts`.

| Method | Path | Purpose |
| --- | --- | --- |
| GET | `/studio/versions` | Version hub: current build, latest release, entries, whether a newer one exists. Cached with an `ETag` (`If-None-Match`). |
| GET | `/studio/versions/{version}/notes` | Release notes for one published version. |
| POST | `/update/install` | Start a background install for a version. Body `{version, rollback?}`. Answers `202` once the move is under way. |
| GET | `/update/install` | Poll progress: phase, bytes received/total, failure code and detail. |
| POST | `/update/cancel` | Stop the running download and clean staging. Body `{version}`. |
| POST | `/update/restart` | Restart into the verified release once the user allows it. Body `{version, force?}`. The client does not restart silently; with a turn in flight it waits for the turn to finish. |
| POST | `/update/health` | Report the running version and the last recorded outcome. |

Failure codes ride the typed refusal envelope so the panel can classify
the cause: network unreachable, interrupted download, bad signature/hash,
full disk, or no published package. The panel shows a readable reason
instead of a generic "version information unavailable" message.

## Release pipeline

`.github/workflows/release-studio-tauri.yml` builds the Tauri shell per
platform, minisign-signs every artifact, and publishes the release.

The update catalog is generated after signing:

- `scripts/studio-update-manifest.mjs` walks the signed artifacts, computes
  each SHA-256, reads its `.minisig`, and writes `latest.json` in the frozen
  schema:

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

A post-publish self-check re-reads the published assets:

- The channel's `latest.json` parses and reports the release version.
- The channel's `studio-versions.json` parses, lists the release just published,
  carries its `manifest` under that release's own tag, and stays newest-first.
- The channel's `versions.json` returns `404`.

## The rollback index the release job publishes

The index is written after the channel carries `latest.json`, in the same job:

- `scripts/studio-versions-index.sh merge` owns the whole read-modify-write. It
  downloads the channel's `studio-versions.json` when that asset already exists,
  merges this release through `scripts/update-versions-index.sh` using the
  release's own published time and `notes.md` asset, validates the merged body,
  uploads it in place, then re-reads what the channel now serves.
- An absent asset is the first release of the line, never an error. A body that
  does not parse is an error: starting over silently is exactly how published
  history is lost, so the job stops instead.
- `scripts/validate-studio-versions-index.mjs` is the single shape check, run on
  the body before upload and again on the copy fetched back from the channel.
- Both writers — the release job and `withdraw-studio-version.yml` — hold the
  `studio-catalog` concurrency group, so neither can merge against the other's
  read.

## The three catalog files and which client reads which

Two update clients exist in this project's history, and three files answer them:

- **New Rust client** reads `latest.json` on the channel release for the version to
  move forward to, and `studio-versions.json` for the releases it may go back to.
- **Retired Go client** (`0.3.0` and earlier) reads `versions.json`, an index of
  published versions and per-version manifests. That index was the old
  upgrade/rollback directory.

`studio-versions.json` is that same index, under a name no Go client asks for:

```json
{"schemaVersion": 1, "updatedAt": "2026-12-13T09:08:07Z",
 "versions": [{"version": "v2.40.0", "tag": "studio-v2.40.0", "channel": "stable",
               "publishedAt": "2026-12-13T09:08:07Z",
               "manifest": ".../releases/download/studio-v2.40.0/latest.json",
               "notes": ".../releases/download/studio-v2.40.0/notes.md"}],
 "withdrawn": [{"version": "v2.36.0", "reason": "...", "withdrawnAt": "..."}]}
```

- `versions` is newest first and capped at `KEEP` rows (20 by default). An entry
  carries no asset URLs or signatures: its `manifest` is that tag's own
  `latest.json`, so a rollback verifies through the path a forward update uses.
- `channel` records how the release ranked when it was published — `stable`, or
  `candidate` for a semver prerelease — taken from the rule
  `scripts/studio-release-flags.sh` applies to GitHub's release flags. No client
  filters on it; it is a record, not a selector.
- A withdrawn release leaves `versions` and keeps its whole row in `withdrawn` with
  a reason, so a client that predates the field simply stops being offered it.
- Merging is additive: `scripts/update-versions-index.sh` never rewrites an entry a
  rerun would collide with and never re-lists a withdrawn version. Restoring one is
  `withdraw-studio-version.yml` with `restore` set.

The Go index parser does **not** filter by channel: the `channel` field is
deserialized but never read back when deciding what to offer or roll back
to. Filtering on `"channel": "studio"` therefore cannot stop an old client
from seeing a newer entry.

Why `versions.json` stays unpublished, deliberately and permanently:

- If this Rust release were listed there, a `0.3.0` client would be offered the upgrade.
- The application identifier changed. That upgrade would install a second
  application instead of replacing the first.
- The release line therefore publishes no `versions.json` asset at all, under any
  name that client requests. `studio-versions.json` is a distinct asset and is
  unreachable to it.
- An old client that cannot read its index stops at a read error; it is
  never guided onto the new identifier.

The public `studio-v0.3.0` release (its 17 signed assets, including
minisigs) is left untouched by this pipeline.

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
- The background checker runs one check 30 s after startup, then every 6 h.
  The master switch defaults on; when off, the loop issues no request. The
  persisted setting that flips the switch and changes the interval lands with
  the host settings slice; the kernel exposes the toggle and interval config.
- Offline or missing-asset answers still carry the running version plus a
  structured reason; the panel does not degrade to a "no install" state.
- The successor-process relaunch boundary is owned by the desktop shell. The
  Rust kernel records the pending relaunch; the shell starts the successor
  from the current executable path, without hard-coding an executable name.
- Delta updates are not implemented here; every verified move stages the
  full artifact.
