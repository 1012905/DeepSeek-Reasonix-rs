---
owner: @SivanCola
backup: @esengine
status: active
reviewed: 2026-12-20
---

# ADR 0002 — Product-tree layout: core, gui, tui

- Status: accepted
- Date: 2026-12-10
- Superseded in part: the `tui/` row is superseded by ADR 0003.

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

The repository root keeps every root manifest and the roots tabulated after the
product trees below. Only three of them are products. The three product trees
are:

| Tree | Contents |
| --- | --- |
| `core/` | The 17 kernel library crates under `core/crates/`, and the `reasonix` CLI binary under `core/apps/reasonix`. |
| `gui/` | The Tauri shell and its Vue SPA at `gui/desktop-tauri/`, plus `gui/apps/reasonix-studio-host` and `gui/apps/reasonix-studio-bootstrap`. |
| `tui/` | The submodule pinned to the terminal product's own repository. Unchanged by this ADR; see `docs/RIKKA_TUI.md`. |

Every moved path gained exactly one directory level, so every relative path
that escaped a crate directory to reach the repository root gained one `..`.
That is a mechanical consequence of the move, not a redesign: no path
resolution was replaced by a helper, and no crate gained a dependency.

The roots the move left in place are not products, and each answers to a named
pair in `.github/CODEOWNERS` rather than to the default rule alone.

| Root | Contents | Answers for it |
| --- | --- | --- |
| `docs/` | Design records, ADRs, contracts, parity ledgers and user guides. | `@SivanCola` / `@esengine` |
| `release-notes/` | Published per-line notes, the text a user reads when a version lands. | `@esengine` / `@SivanCola` |
| `evidence/` | Dated measurement records — screenshots, drill logs, fix reports. Read as the record of what was measured, never as an input. | `@esengine` / `@SivanCola` |
| `scripts/` | Release, packaging and CI helper scripts, and the Node suites that pin them. | `@esengine` / `@SivanCola` |
| `xtask/` | The repository's own Cargo tasks: the parity, dependency, lint, ports and release gates. | `@esengine` / `@SivanCola` |
| `npm/` | The published `reasonix` npm wrapper and its publish path. | `@esengine` / `@SivanCola` |
| `tests/` | Cross-boundary harnesses with their own package roots: the ACP conformance suite and the plugin-kit suite. | `@esengine` / `@SivanCola` |
| `integrations/` | Relocated third-party plugin kits, kept buildable where a kit carries its own lockfile. | `@esengine` / `@SivanCola` |
| `workers/` | The hosted TypeScript side of the product: the accounts worker, the crash-report and registry worker, the forum worker, and the remote pairing relay. Deployed by their own workflows; the kernel's account and telemetry clients name these paths as their counterpart. | `@esengine` / `@SivanCola` |
| `.github/` | Workflows, CODEOWNERS, dependabot and label policy. | `@esengine` / `@SivanCola` |
| `.reasonix/` | Project slash-commands the product reads from its own checkout. | `@esengine` / `@SivanCola` |
| `.cargo/` | The workspace `config.toml`: the `xtask` alias and the Windows linker choice. | `@esengine` / `@SivanCola` |
| `.githooks/` | The local `pre-push` gate. | `@esengine` / `@SivanCola` |

`.migration-backup/` carries the tracked wave-6 Go-source archive. It is a
transient snapshot, not a root anybody answers for, so it keeps the default
rule and gains no CODEOWNERS entry of its own. `docs/parity/GO-REMOVAL.md`
records the decision that it stays and is not counted as Go source, and
`docs/blockers.md` still cites it as a wave's rollback net, so nothing in this
wave removes it.

## Path-keyed gates were re-keyed, not reset

Several gates and baselines key on a path prefix. Each was re-pointed at the
new location and then re-run; none was reset, skipped, or had its budget
lowered to accommodate the move.

| Artefact | Re-keyed to |
| --- | --- |
| `xtask/src/manifest.rs` member discovery | `core/crates`, `core/apps`, `gui/apps` |
| `xtask/src/panic_stats.rs`, `xtask/src/lint/rust.rs` `RUST_PREFIXES` | `core/crates/`, `core/apps/`, `gui/apps/`, `gui/desktop-tauri/src-tauri/` |
| `xtask/src/ports.rs` `HOST_DIR` / `FRONTEND_DIR` | `core/crates/serve/src`, `gui/desktop-tauri/src/port` |
| `xtask/src/release.rs` `TAURI_CONF` | `gui/desktop-tauri/src-tauri/tauri.conf.json` |
| `xtask/src/lint/rules.rs` `STYLES_DIR`, `SIZE_EXEMPT_PREFIXES` | `gui/desktop-tauri/src/styles`, `gui/desktop-tauri/src/i18n/` |
| `xtask/src/lint/wireparity_table.rs` pair table | `core/crates/...`, `gui/desktop-tauri/src/...` |
| `xtask/lint-baseline.json` `files` keys | `core/crates/...` |
| `xtask/coverage-baseline.json` `path` values | `core/crates/...` |
| `.github/labeler.yml`, `.github/dependabot.yml`, `.github/workflows/*` | `core/...`, `gui/...` |
| `.gitignore` build-artifact rules | `core/crates/*/target/`, `gui/desktop-tauri/...` |
| `AGENTS.md` sensitive-area declarations | `core/crates/safety/**`, `core/crates/platform/**`, `core/crates/ext/src/mcp/**`, `core/crates/serve/src/**`, `core/crates/agent/src/approval/**` |

The `crates` key in `xtask/coverage-baseline.json` is a JSON key the gate
splits on, not a path, and it was left alone; only the `path` values moved.

Re-run after the move: `cargo fmt --all --check`, `cargo clippy --workspace
--all-targets -- -D warnings`, `cargo test --workspace`, `cargo xtask parity
--check`, `cargo xtask deps --check` and `cargo xtask lint`.

Also re-run: `cargo xtask ports`, `cargo xtask release`, `cargo xtask coverage
--check`, `cargo deny check`, and the Tauri shell's own `pnpm typecheck`,
`pnpm test` and `cargo test --manifest-path
gui/desktop-tauri/src-tauri/Cargo.toml`.

## Deliberately left holding the old paths

- `docs/adr/0001-crate-layout.md` and `docs/kernel-rs/AGENTS.md` are the frozen
  decision record. Their path references sit in Go-to-Rust mapping tables that
  describe the tree as it stood when the decision was taken, and rewriting them
  would edit the record rather than the repository.
- `release-notes/**` is published text and `evidence/**` is dated reports; both
  are read as the record of what shipped and what was measured.

## CODEOWNERS

Every tracked root now carries its own rule, so no path in the tree is owned by
the default rule alone. The pair each rule names is the pair the documents
already inside that root declare, which means the roots are addressed rather
than differentiated: outside `docs/`, every one of them answers to the same
default pair. Splitting that is still owed and is not claimed here.

`/TUI/` carries a trailing slash since ADR 0003: the path is a directory
holding a vendored distribution, no longer a submodule gitlink. This section
wrote it `/tui` without one while the `codeowners` rule failed a pattern that
matched no entry in the parent index, and ADR 0005 freezes the casing this
paragraph carries.

## Consequences

- A reader can place any path by its first segment, and the crate direction
  graph in ADR 0001 is untouched by the move.
- `gui/desktop-tauri` remains its own npm and Cargo root and stays excluded
  from the kernel workspace; only its location changed.
- The path-keyed gates now key on the new prefixes, so a future move of a
  product tree has to re-key the same table again.
