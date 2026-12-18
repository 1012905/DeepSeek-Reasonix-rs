---
owner: @SivanCola
backup: @esengine
status: active
reviewed: 2026-12-10
---

# ADR 0002 — Product-tree layout: core, gui, tui

- Status: accepted
- Date: 2026-12-10
- Superseded in part: the `TUI/` row is superseded by ADR 0003.

## Context

The repository carried three products in one flat root: the Rust kernel
(`crates/`, `apps/reasonix`) and the Tauri desktop shell (`desktop-tauri/`, the
two Studio binaries under `apps/`).

The terminal product reached the kernel over a process boundary from its own
repository and was mounted as the `tui` submodule.

Nothing in the directory tree said which product a path belonged to, so a
reader had to know the crate names to place a file.

ADR 0001 and `docs/kernel-rs/AGENTS.md` §4.2 freeze the crate dependency
direction and the reason for every edge. That graph is expressed in bare crate
names and is unaffected by where the crates live on disk.

This ADR records the directory move only; it does not restate, relax, or
re-derive the direction graph, and ADR 0001 remains the authority for it.

## Decision

The repository root keeps `xtask/`, `workers/`, `integrations/`, `npm/`,
`scripts/`, `tests/`, `docs/`, `evidence/`, `release-notes/` and every root
manifest. The three product trees are:

| Tree | Contents |
| --- | --- |
| `Core/` | The 17 kernel library crates under `Core/crates/`, and the `reasonix` CLI binary under `Core/apps/reasonix`. |
| `GUI/` | The Tauri shell and its Vue SPA at `GUI/desktop-tauri/`, plus `GUI/apps/reasonix-studio-host` and `GUI/apps/reasonix-studio-bootstrap`. |
| `TUI/` | The submodule pinned to the terminal product's own repository. Unchanged by this ADR; see `docs/RIKKA_TUI.md`. |

Every moved path gained exactly one directory level, so every relative path
that escaped a crate directory to reach the repository root gained one `..`.
That is a mechanical consequence of the move, not a redesign: no path
resolution was replaced by a helper, and no crate gained a dependency.

## Path-keyed gates were re-keyed, not reset

Several gates and baselines key on a path prefix. Each was re-pointed at the
new location and then re-run; none was reset, skipped, or had its budget
lowered to accommodate the move.

| Artefact | Re-keyed to |
| --- | --- |
| `xtask/src/manifest.rs` member discovery | `Core/crates`, `Core/apps`, `GUI/apps` |
| `xtask/src/panic_stats.rs`, `xtask/src/lint/rust.rs` `RUST_PREFIXES` | `Core/crates/`, `Core/apps/`, `GUI/apps/`, `GUI/desktop-tauri/src-tauri/` |
| `xtask/src/ports.rs` `HOST_DIR` / `FRONTEND_DIR` | `Core/crates/serve/src`, `GUI/desktop-tauri/src/port` |
| `xtask/src/release.rs` `TAURI_CONF` | `GUI/desktop-tauri/src-tauri/tauri.conf.json` |
| `xtask/src/lint/rules.rs` `STYLES_DIR`, `SIZE_EXEMPT_PREFIXES` | `GUI/desktop-tauri/src/styles`, `GUI/desktop-tauri/src/i18n/` |
| `xtask/src/lint/wireparity_table.rs` pair table | `Core/crates/...`, `GUI/desktop-tauri/src/...` |
| `xtask/lint-baseline.json` `files` keys | `Core/crates/...` |
| `xtask/coverage-baseline.json` `path` values | `Core/crates/...` |
| `.github/labeler.yml`, `.github/dependabot.yml`, `.github/workflows/*` | `Core/...`, `GUI/...` |
| `.gitignore` build-artifact rules | `Core/crates/*/target/`, `GUI/desktop-tauri/...` |
| `REASONIX.md` sensitive-area declarations | `Core/crates/safety/**`, `Core/crates/platform/**`, `Core/crates/ext/src/mcp/**`, `Core/crates/serve/src/**`, `Core/crates/agent/src/approval/**` |

The `crates` key in `xtask/coverage-baseline.json` is a JSON key the gate
splits on, not a path, and it was left alone; only the `path` values moved.

Re-run after the move: `cargo fmt --all --check`, `cargo clippy --workspace
--all-targets -- -D warnings`, `cargo test --workspace`, `cargo xtask parity
--check`, `cargo xtask deps --check` and `cargo xtask lint`.

Also re-run: `cargo xtask ports`, `cargo xtask release`, `cargo xtask coverage
--check`, `cargo deny check`, and the Tauri shell's own `pnpm typecheck`,
`pnpm test` and `cargo test --manifest-path
GUI/desktop-tauri/src-tauri/Cargo.toml`.

## Deliberately left holding the old paths

- `docs/adr/0001-crate-layout.md` and `docs/kernel-rs/AGENTS.md` are the frozen
  decision record. Their path references sit in Go-to-Rust mapping tables that
  describe the tree as it stood when the decision was taken, and rewriting them
  would edit the record rather than the repository.
- `release-notes/**` is published text and `evidence/**` is dated reports; both
  are read as the record of what shipped and what was measured.

## CODEOWNERS

Three rules name the product trees. They carry the default pair
(`@esengine` / `@SivanCola`) because the move named the trees; it did not
decide who answers for each one. Differentiating ownership is still owed and is
not claimed here.

`/tui` carries no trailing slash on purpose: it is a submodule gitlink, so a
directory pattern matches no entry in the parent index and the `codeowners`
rule would fail for matching nothing.

## Consequences

- A reader can place any path by its first segment, and the crate direction
  graph in ADR 0001 is untouched by the move.
- `GUI/desktop-tauri` remains its own npm and Cargo root and stays excluded
  from the kernel workspace; only its location changed.
- The path-keyed gates now key on the new prefixes, so a future move of a
  product tree has to re-key the same table again.
