---
owner: @SivanCola
backup: @esengine
status: active
reviewed: 2026-12-10
---

# Rikka TUI

## Purpose

`tui/` is a git submodule pointing at a standalone terminal UI for agent
programs. It is not a member of the kernel workspace, and no kernel crate
depends on it.

## Reference

| Fact | Value |
| --- | --- |
| Path | `tui/` |
| Upstream | `https://gitee.com/rikkarikka/rikka-tui.git` |
| Pinned commit | `f64c42febd89c7384e0d15e94c4d6b2a4e7e7c74` |
| Workspace | its own; the crates under `tui/crates/` are not kernel crates |
| Reasonix integration | `tui/adapters/reasonix-adapter`, which drives the Studio host over HTTP and SSE |
| Binaries | `agent-tui` and `agentrack`, built upstream |

## Steps

Fetch the submodule after a clone:

```bash
git submodule update --init --recursive
```

Move the pin to the upstream tip:

```bash
git submodule update --remote tui
git add tui
```

## Boundaries

1. `core/crates/tui` (`reasonix-tui`) is a different thing: the kernel's own
   terminal frontend, still an empty placeholder. Nothing under `tui/` fills
   it, and nothing in the kernel reads `tui/`.
2. No kernel gate scans `tui/`. `cargo xtask deps --check`, `cargo xtask lint`,
   `deny.toml` and the kernel `Cargo.lock` all scope to the kernel workspace,
   and a submodule is one gitlink to `git ls-files`.
3. No CI job builds `tui/`. Its build, its release and its dependency policy
   are upstream's.
4. `tui/adapters/` is upstream's own tree, excluded from its workspace. Its
   files MUST NOT be referenced from this repository, and this repository's
   files MUST NOT be referenced from it.
