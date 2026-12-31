---
owner: @SivanCola
backup: @esengine
status: active
reviewed: 2026-12-18
---

# ADR 0004 — Terminal frontend source is imported at `tui/rikka/`

- Status: accepted
- Date: 2026-12-18

## Context

ADR 0002 reserved `/core`, `/tui` and `/gui` for the kernel, the terminal
frontend and the desktop frontend, and ADR 0003 made `tui/` an ordinary
directory holding the unpacked `ReasonixTUI_v0.1.3.zip`: 70 files, about 146 MB,
every binary built elsewhere. That left the terminal product's source outside
this repository, so a change to it had no landing place here.

The terminal frontend and the desktop frontend are two independent interaction
sets over one kernel. `core/crates/tui` (`reasonix-tui`) and
`core/crates/serve` with `gui/desktop-tauri` are each a frontend; neither is a
layer of the other, and neither reaches the other except through the kernel.
The desktop line is released at `1.0.0-alpha.6`. The terminal line had never
been given a version of its own.

The upstream tree is `https://gitee.com/rikkarikka/rikka-tui`, public, MIT,
default branch `main`. Its root manifest is `[workspace] resolver = "3"` with 21
members under `crates/`, `exclude = ["adapters"]`, and
`[workspace.package] version = "0.1.0"`, `license = "MIT"`,
`rust-version = "1.92"`, `edition = "2024"`.

## Decision

`tui/` now carries two things, and ADR 0003 stands unchanged for the first.

| Path | Content | Authority |
| --- | --- | --- |
| `tui/*.cmd`, `tui/*.exe`, `tui/*.toml`, `tui/*.example`, `tui/t/` | the vendored v0.1.3 Windows distribution, 70 files, unmodified | ADR 0003 |
| `tui/rikka/` | the terminal product's own source, an independent Cargo workspace | this ADR |

The upstream tree entered at the import commit `7f4bf8a052` verbatim, preserving
relative paths: 1475 files, 12,575,270 bytes (summed from that tree's blobs),
each stored blob equal to the upstream git blob SHA-1. No
upstream file was renamed, merged, edited or dropped, and no directory was
pruned. `tui/rikka/LICENSE` is upstream's MIT text as shipped.

`7f4bf8a052` is a pre-rebase id that no ref in this repository reaches; the
same import — same subject, same 1475-file list, identical `tui` tree
`6195223a171` — is `dfaeaec3cf7`, reachable from `fix/tui-windows-input` and
from the local `refs/heads/backup/tui-import-pre-rebase`.

The import is a **snapshot without history**, pinned to upstream commit
`6151e4ce07d16e712e8d072c326091e1dd4ea16a`, dated 2026-12-17T19:21:41+08:00. It
is not a submodule and carries no remote. Re-pinning the terminal frontend is a
future import of a new commit, the same shape ADR 0003 named: not
`git submodule update`.

The version line was opened at `1.0.0-alpha.1` in `tui/rikka/Cargo.toml`, so the
terminal line has a first release number beside the desktop line's
`1.0.0-alpha.6`.

All 21 members inherit `[workspace.package] version`, and `tui/rikka/Cargo.lock`
records that number for each of them; those 21 lines moved and no others.

The `adapters/` sub-workspaces are excluded from the upstream workspace by
upstream's own manifest and keep their own versions, as do the four further lock
files under `tools/`. At the import commit these two files were the only
deviation from upstream bytes; the divergence this branch now carries over the
snapshot is recorded under Consequences.

No path dependency inside the imported workspace carries a version requirement,
so the bump needs no companion edit in the 21 member manifests.

The lock was then confirmed against the manifests rather than assumed:
`cargo metadata --locked --format-version 1` in `tui/rikka` exits 0 and reports
`1.0.0-alpha.1` for each of the 21 workspace members and for no other package,
which is what `cargo update --workspace --locked` would have computed.

The 400 third-party packages resolve; they are not built by any kernel lane.

`cargo xtask release` reads the kernel root `Cargo.toml`, the three
`gui/desktop-tauri` mirrors and `release-notes/studio/`, and now the same set for
the terminal line: `tui/rikka/Cargo.toml` and `release-notes/tui/`.
`1.0.0-alpha.1` is therefore a number a gate holds.

The release pipeline is `.github/workflows/release-tui.yml`, which builds the
workspace and the three adapters on Windows and Linux, packages them with
`scripts/tui-dist.py`, and publishes one archive plus one sha256 sidecar per
platform.

`.github/workflows/tui.yml` runs the imported tree's own checks on
`TUI/rikka/**` changes, because upstream's workflows land inert here.

`cargo xtask deps --check` reports 20 manifests and 58 internal edges on this
commit, unchanged by the import: the terminal workspace is not in that graph.

Nothing in the kernel builds, tests or reads `tui/rikka/`. It is not a member of
the kernel workspace, is not a path dependency of any kernel crate, and appears
in no kernel `Cargo.lock`. `cargo metadata --no-deps --format-version 1` at the
repository root returns an identical 21-member set with the tree on disk and
without it, so no `exclude` entry was needed.

## Consequences

One gate does reach the imported files, and the record is here rather than in
`docs/RIKKA_TUI.md`'s earlier claim. `cargo xtask lint` walks tracked paths by
extension rather than by workspace membership, so it reads imported `.md` and
`.ts` files. Measured on this commit, against a baseline that recorded none of
them:

| Rule | New findings | New files | Weight over ceiling |
| --- | --- | --- | --- |
| `doc-owner` | 116 | 116 | 122 over 0 |
| `doc-prose` | 8 | 8 | 89 over 2901 |
| `file-size` | 2 | 2 | 665 over 486 |

The gate therefore fails on this commit, and the kernel's own files contribute
nothing new. The disposition taken is the first of the two that were open: the
imported tree leaves the lint universe.

`xtask/src/lint/rules.rs` names it in one constant, `FOREIGN_TREES`, applied
before any rule collects a file, the way `node_modules` and `vendor` are already
skipped.

Measured on the same tree with the filter reverted, `cargo xtask lint` exits 1 on
the counts above; with the filter in place it exits 0, and `cargo xtask deps
--check` and `cargo xtask ports` are unchanged by it.

No debt was recorded instead, because `cargo xtask lint --update` would have held
the terminal lane to a ratchet written for the kernel's own prose conventions, and
those are not the conventions this snapshot follows. The exemption is a scope
statement, not a claim that the imported tree is clean: it is judged by its own
repository's gates, which `.github/workflows/tui.yml` runs.

CodeQL takes the same scope for the same reason. The first import run raised three
new alerts of `rust/cleartext-logging`: an adapter's diagnostic naming the ACP
session it is abandoning, an adapter CLI printing the session id the operator asked
it to create, and a token-count assertion whose local variable is misnamed `uuid`.

Two of the three are intended output, not leakage. So the open choices were to
rewrite shipped vendored code to satisfy a scanner, to exclude the query repo-wide
and lose the verdict on this repository's own 550 baseline findings, or to narrow
the scanned universe. `.github/codeql/codeql-config.yml` narrows it: `TUI/rikka/**`
is ignored, and everything this repository writes stays in scope.

The cost is stated rather than implied: a terminal archive a user downloads carries
no CodeQL result from this repository. It still carries the terminal lane's own
gates — format, clippy under `-D warnings`, tests, the tree's xtask checks, the
`agent-tui --smoke` run, and the adapter builds.

The snapshot is not frozen at its import commit. Between `7f4bf8a052` and the
`tui-v*` tag, this repository changed the tree in two ways:

| Change | Count | What it is |
| --- | --- | --- |
| files edited | 26 | 18 to meet the pinned 1.99.1 `fmt` and `clippy` under `-D warnings`, 8 on the Windows input path, the git-status path join and the gates that cover them |
| files added | 80 | the generated asset baseline `xtask assets --check` audits, which upstream does not store |

So the terminal archive a user downloads is not upstream's build of `6151e4c`; it
is that commit with these 26 edits. `git diff --name-status 7f4bf8a052 HEAD --
TUI/rikka` is the list, and the next import reconciles them instead of
overwriting them.

The imported tree brings its own `.gitattributes`, and git resolves attributes
from the deepest file. It therefore governs `TUI/rikka/**` in place of the root
rule `TUI/** -text`: text files are detected and normalised to `eol=lf`, with
`.bat`, `.cmd` and `.ps1` checked out `eol=crlf`.

The stored blobs matched upstream byte-for-byte at the import commit, because
upstream committed them under the same rules. No override was added, because
`tui/rikka/.gitattributes` is itself one of the 1475 imported files and replacing
it would break the verbatim property at that commit; the 26 files edited here
since were edited through git, so they are normalised by the same rules.

Four dispositions follow from the shape of the tree and are recorded as gaps,
not as decisions:

- Upstream's four `.github/workflows/*.yml` files land inert. GitHub reads
  workflows only from the repository root, so `tui/rikka/.github/` is source
  that no runner here will execute. `.github/workflows/tui.yml` covers its
  `check` job on two of three platforms: no macOS leg, no
  `--no-default-features` pass, and no smoke of the four lab binaries
  (`render-gallery`, `input-lab`, `shell-repl`, `media-lab`) that upstream runs
  beside `agent-tui`.
- Upstream's `deny` job is not reproduced. `tui/rikka/deny.toml` ships with the
  snapshot and states that tree's licence and advisory policy; the kernel runs
  `cargo deny` against its own graph, which does not contain the terminal
  workspace, so nothing here reads that file yet.
- The upstream `.gitignore` at `tui/rikka/.gitignore` becomes live for our
  `git add` under that subtree, while none of the 1475 imported paths was
  ignored by our own rules at import time.
- The kernel's `.gitattributes` checkout rules and `core.autocrlf=true` mean a
  re-checkout of the `eol=crlf` files yields CRLF bytes that differ from the
  stored upstream blob. Reading the tree with `--no-filters` is the only correct
  comparison.
