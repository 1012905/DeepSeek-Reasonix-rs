---
owner: @SivanCola
backup: @esengine
status: active
reviewed: 2026-12-12
---

# ADR 0003 — `TUI/` holds a vendored binary distribution

- Status: accepted
- Date: 2026-12-12

## Context

ADR 0002 recorded `TUI/` as a submodule pinned to the terminal product's own
repository, and `docs/RIKKA_TUI.md` described how to fetch and re-pin it.

No gate read that submodule: the kernel workspace, `cargo xtask deps --check`,
`cargo xtask lint` and `deny.toml` all scope to the kernel, and a submodule is
one gitlink to `git ls-files`.

A packaged Windows distribution now exists, `ReasonixTUI_v0.1.3.zip`: 70
files, about 146 MB, holding this repository's own binaries, the terminal
product's binaries, two launch scripts, configuration examples and a bundled
Windows Terminal.

## Decision

`TUI/` becomes an ordinary directory of this repository and holds that
distribution, unpacked verbatim. The submodule gitlink and `.gitmodules` are
removed, and `docs/RIKKA_TUI.md` describes what the directory contains.

Nothing builds, lints or tests `TUI/`. It is not a Cargo workspace member and
no kernel crate reads it.

## Consequences

- The repository gains about 146 MB of binaries in its history. The largest
  file is `reasonix-studio-host.exe` at 48.8 MB.
- `.github/CODEOWNERS` names `/tui/` with a trailing slash, because the path
  is a directory again; ADR 0002's note that the pattern must not match a
  gitlink no longer holds.
- The terminal product's own repository is no longer referenced from here. A
  future re-pin is a new decision, not a `git submodule update`.
- The distribution bundles third-party binaries. Microsoft Windows Terminal
  keeps its notice at `TUI/t/NOTICE.html`, and the terminal product is
  redistributed here as a binary only.
- ADR 0002's `TUI/` row is superseded by this ADR; the rest of ADR 0002
  stands.
