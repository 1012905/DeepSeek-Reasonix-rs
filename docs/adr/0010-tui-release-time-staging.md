---
owner: @SivanCola
backup: @esengine
status: active
reviewed: 2026-12-30
---

# ADR 0010 — The Windows installer stages the terminal; the tree stops carrying it

- Status: accepted
- Date: 2026-12-30
- Supersedes: ADR 0003 in full and ADR 0004 in full. ADR 0002's `tui/` row and
  ADR 0005's casing freeze are untouched: the root `TUI/` remains a product
  root, only its contents change.

## Context

ADR 0003 made `TUI/` an ordinary directory holding the unpacked
`ReasonixTUI_v0.1.3.zip`, and ADR 0004 added `TUI/rikka/` — the terminal
product's source, imported verbatim as a snapshot without history at upstream
commit `6151e4ce07d16e712e8d072c326091e1dd4ea16a`.

Pre-rebase ids cited in this branch's commit messages resolve in no published ref:
they live only in the local `refs/tui-import/main`, and their branch-side
equivalents are the commits of the same subject and the same file list.

Those two records put 70 distribution paths (12 at `TUI/` and 58 under
`TUI/t/`, including an 11,964,792-byte `resources.pri`) and 1555 source files
carrying 358,584 lines into this repository, so that a Windows user could get
the terminal from a clone.

Neither record was free, and ADR 0004 measured the cost itself. Three exemptions
exist only because of those bytes:

| Exemption | File | Exists for |
| --- | --- | --- |
| `FOREIGN_TREES` | `xtask/src/lint/rules.rs:31` | the imported tree fails `doc-owner`, `doc-prose` and `file-size` |
| CodeQL ignore | `.github/codeql/codeql-config.yml:18` | the imported tree raised alerts this repository will not rewrite vendored code to answer |
| the `tui` release line | `xtask/src/release.rs:26` | `TUI/rikka/Cargo.toml` is a manifest this gate can cross-check |

Upstream now publishes the same artifact as a release asset. The Windows installer
can therefore stage the terminal at release time from that asset, which is the
shape this ADR chooses: the bytes arrive on the release leg, and the tree keeps
the two things that are this repository's own — the adapter wiring the terminal
boots with, and the identity of the archive it is combined with.

## Decision

### `TUI/` holds configuration and a pin, and no binary

| Path | Content |
| --- | --- |
| `TUI/startup.toml` | this repository's adapter wiring: `${RIKKA_TUI_EXE_DIR}/adapters/reasonix/reasonix-adapter.exe` reaching `../reasonix-studio-host.exe`, which is where `GUI/desktop-tauri/src-tauri/src/layout.rs:40` puts the host in a packaged build |
| `TUI/bundle.json` | the staged terminal's identity — tag, URL, size and two digests, measured on the date it records |

Everything else under `TUI/` is gone, and with it ADR 0003's directory of
binaries and ADR 0004's snapshot.

### The Windows release leg downloads the terminal and refuses it on identity

`.github/workflows/release-studio-tauri.yml` gains a step before
`pnpm tauri build` on the Windows matrix arm only. It reads `TUI/bundle.json`,
downloads into a fresh directory under `$env:RUNNER_TEMP`, compares the
archive's byte count and SHA-256 against the manifest, expands, compares the
terminal binary's SHA-256, and only then moves the folder into
`src-tauri/bin/rikkatui`. Any mismatch throws before a `Copy-Item` or
`Move-Item` reaches the package.

The rule this satisfies is the standing one: a leg that consumes a download
pins the declared size and a digest before it verifies anything. The size comes
first because a short read is a different failure from a moved artifact, and
collapsing the two into a digest mismatch sends a maintainer to the wrong door.

Two digests, not one, because the artifact the installer carries is the
executable and the archive is only how it travels. A zip whose entry list,
compression level or timestamps move keeps the executable's digest and loses the
archive's; pinning both says which of the two upstream changed.

### The tag is fixed, and `latest` is not used

`https://gitee.com/rikkarikka/rikka-tui/releases/download/latest/…` names
whatever the publisher's newest release happens to be, so a leg that reads it
builds a different installer on two runs of the same commit. The manifest names
`v1.0.0-rc.1`, and the URL carries that tag.

Moving the installer to a new terminal build is then an edit to `TUI/bundle.json`
with a re-measured digest, reviewed as the dependency bump it is — the same
relationship ADR 0004 called "a new import of a new commit", now without 357k
lines of a diff.

### The measured bytes

Recorded from one download into a scratch directory on 2026-12-30, and the
numbers `TUI/bundle.json` carries:

| Quantity | Value |
| --- | --- |
| archive | `agent-tui-x86_64-pc-windows-msvc.zip`, 44,935,871 bytes |
| archive SHA-256 | `c55d186cdbed6b189956f49d2e924ce1a3f4f9667a9c0d8eb74febbecd1f5922` |
| entries | 3649 paths, 145,868,160 bytes uncompressed, all under one top folder `agent-tui-release-x86_64-pc-windows-msvc/` |
| terminal binary | `agent-tui.exe`, 20,708,864 bytes |
| terminal binary SHA-256 | `0c84ec9f1d9d2e4a236fbd4d64abecda7a4c47a2c7352b94fc6b659af9741245` |
| publisher's `latest` alias | the same archive digest at measurement time, so retargeting the tag moved no bytes |

The archive's own `startup.toml` is 1072 bytes and the staged folder keeps
this repository's 380-byte file, copied over it: the packaged adapter wiring is
owned here, and the download supplies no configuration.

### What the release leg stops being able to prove

Nothing here builds, tests, scans or smoke-runs the terminal binary. Under ADR
0004 the tree at least carried source a leg could compile; now the only claims
this repository makes about the shipped `rstui.exe` are its size and two digests.

That is narrower than it reads. A digest proves which bytes were staged, not that
they are safe, and not that they behave as the UI describes.

The rename `agent-tui.exe` → `rstui.exe` changes only the file name in the
package. `docs/RIKKA_TUI.md` and ADR 0004 both recorded that the crate keeps the
upstream name, so `--version`, `--help` and the data directory under
`%APPDATA%` are upstream's, and this repository holds no source that would let
it verify or contradict that from these bytes.

## Consequences

- The `TUI/rikka/**` triggers die with the tree.

  - `.github/workflows/tui.yml` and `.github/workflows/release-tui.yml` are
    deleted rather than retargeted: a leg whose working directory does not exist
    cannot be repointed at anything, and leaving it green-on-absence is a check
    that reports on nothing.
  - Their packaging tools go with them — `scripts/tui-dist.py`, its test, and
    `scripts/check-tui-archive.py`, whose only caller was that release leg — and
    `ci.yml` drops all five from its actionlint list and its two script-test
    lists.
  - `scripts/ci-automation.test.mjs` is synced in the same commit: its
    post-publish-GREP pin and its `tui#check` double-install pin both read the
    deleted files. A guard whose target moved is the green that never happened.
- `xtask/src/lint/rules.rs:31` keeps a `FOREIGN_TREES` entry that matches no
  path. It is inert, not wrong, and `xtask/**` is outside this lane: retiring
  the constant is a separate change with its own reading of `cargo xtask lint`.
- `cargo xtask release` stops cross-checking a line it used to check.

  - The presence-tracking arm at `xtask/src/release.rs:709` maps a missing
    `TUI/rikka/Cargo.toml` to `None`; `check_line` at `:134` turns a `None`
    version into zero violations; `success_reports` at `:446` prints "line tui is
    not in this tree, nothing to check" and the command exits 0.
  - `release-notes/tui/` is read only inside that same `Some(manifest)` arm, so
    a note that outlives its manifest stops being drift as well.
  - The only state still distinguished is a manifest that fails to read for some
    reason other than `NotFound`, which is an error rather than a skip. Absence
    and health now print the same green.
  - Making the skip fail, or retiring the line, is R4's owner's call, not this
    lane's.
- `release-notes/tui/1.0.0-alpha.1.md` stands as a dated record of a terminal
  release this repository built, and nothing publishes it.
- `TUI/` is now two small text files, so `.gitattributes:31` and `.gitignore:69`
  keep their rules for a tree that no longer needs them; both are inert the same
  way `FOREIGN_TREES` is, and neither is a claim about a binary. They stay.
- The Windows package grows by the archive's contents: 3649 paths, 145,868,160
  uncompressed bytes, of which the terminal binary is 20,708,864.
- The other 125,159,296 uncompressed bytes are four adapters. One of them,
  upstream's own `reasonix-studio-host.exe` at 43,712,512 bytes under
  `adapters/reasonix/`, is a second Studio host that `TUI/startup.toml` never
  references, because the packaged build already ships its own at
  `bin/reasonix-studio-host.exe`. Narrowing the staged folder is an upstream
  packaging question; this record states the weight rather than pretending it is
  only the terminal.
- PATH is now installer state:
  `GUI/desktop-tauri/src-tauri/nsis-hooks.nsh` adds and removes
  `"$INSTDIR\bin\rikkatui"` on the same registry scope the installer mode chose,
  and `GUI/desktop-tauri/src-tauri/src/tuipath.rs` offers the same edit at
  runtime.
- Neither of those two paths sits in a declared sensitive area: `AGENTS.md`
  §Sensitive areas declares five `Core/crates/**` prefixes plus
  `.github/workflows/**`, and `GUI/desktop-tauri/` is routed to its owners by
  `.github/CODEOWNERS` instead, so an edit to either owes an owner review rather
  than a security one.
- The sensitive half of this consequence is the staging step, which lives in the
  declared workflow prefix.
- ADR 0003 and ADR 0004 are left exactly as written. ADR 0002 carries a
  `- Superseded in part:` line naming ADR 0003, which is this repository's
  convention for a back-pointer; this lane does not add the two equivalent lines
  to 0003 and 0004, so the supersession is recorded only in the direction that
  matters — from here to them.
