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

The upstream tree was imported verbatim, preserving relative paths: 1475 files,
12,575,094 bytes, each stored blob equal to the upstream git blob SHA-1. No
upstream file was renamed, merged, edited or dropped, and no directory was
pruned. `tui/rikka/LICENSE` is upstream's MIT text as shipped.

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
files under `tools/`. These two files are the only deviation from upstream bytes
in the imported tree.

No path dependency inside the imported workspace carries a version requirement,
so the bump needs no companion edit in the 21 member manifests. The follow-up
that confirms the 21 hand-moved lock lines equal what cargo computes is
`cd tui/rikka && cargo update --workspace --locked`; it was not run here, because
resolving 400 third-party packages is outside this lane.

`cargo xtask release` reads the root `Cargo.toml`, the three `gui/desktop-tauri`
mirrors and `release-notes/studio/`. It never reads `tui/`, so `1.0.0-alpha.1` is
a number no gate holds to yet; giving the release gate a second frontend line is
open work. `cargo xtask deps --check` reports 20 manifests and 58 internal edges
on this commit, unchanged by the import.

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
nothing new. Two dispositions are open and neither is decided here: exempt the
imported tree from the document rules the way `node_modules` and `vendor` are
exempted, or record the imported debt with `cargo xtask lint --update` and hold
the terminal lane to it. Widening a recorded budget needs the justification in
the pull request either way.

The imported tree brings its own `.gitattributes`, and git resolves attributes
from the deepest file. It therefore governs `tui/rikka/**` in place of the root
rule `tui/** -text`: text files are detected and normalised to `eol=lf`, with
`.bat`, `.cmd` and `.ps1` checked out `eol=crlf`.

The stored blobs still match upstream byte-for-byte, because upstream committed
them under the same rules. No override was added, because
`tui/rikka/.gitattributes` is itself one of the 1475 imported files and replacing
it would break the verbatim property.

Three dispositions follow from the shape of the tree and are recorded as gaps,
not as decisions:

- Upstream's four `.github/workflows/*.yml` files land inert. GitHub reads
  workflows only from the repository root, so `tui/rikka/.github/` is source
  that no runner here will execute.
- The upstream `.gitignore` at `tui/rikka/.gitignore` becomes live for our
  `git add` under that subtree, while none of the 1475 imported paths was
  ignored by our own rules at import time.
- The kernel's `.gitattributes` checkout rules and `core.autocrlf=true` mean a
  re-checkout of the `eol=crlf` files yields CRLF bytes that differ from the
  stored upstream blob. Reading the tree with `--no-filters` is the only correct
  comparison.
