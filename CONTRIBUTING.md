---
owner: @esengine
backup: @SivanCola
status: active
reviewed: 2026-12-06
---

# Contributing to Reasonix

Thank you for your interest in contributing to Reasonix! This guide covers
everything you need to get started with the Rust kernel and the Tauri shell.

## Prerequisites

- **Rust toolchain 1.99.1**, pinned by `rust-toolchain.toml`; `rustfmt` and
  `clippy` ship with the pinned components. Install via `rustup`; the
  toolchain auto-downloads on first build.
- **Git** for version control.
- **Node 24 and pnpm 10** — optional, only needed to build or test
  `gui/desktop-tauri/`.

## Getting started

```bash
cargo build --workspace
cargo test --workspace
```

The two shippable binaries are `reasonix` (`core/apps/reasonix`) and
`reasonix-studio-host` (`gui/apps/reasonix-studio-host`).

## Project structure

| Path | Purpose |
| --- | --- |
| `core/crates/core` (`reasonix-core`) | Foundational primitives: encoding, file lock/path/util, envvars, i18n, secrets, shell AST, VCS. |
| `core/crates/contract` (`reasonix-contract`) | Frozen wire and data contracts: event envelopes, provider and tool surfaces, error codes, pricing book. |
| `core/crates/platform` (`reasonix-platform`) | OS-facing primitives: process/signal, logs, crash report, handles, locks, path cleaning, probe, repair. |
| `core/crates/config` (`reasonix-config`) | TOML schema, defaults, layering, path roots. |
| `core/crates/safety` (`reasonix-safety`) | Path validation, shell AST rules, redaction, egress/redirect guards, permission decisions, sandbox seam. |
| `core/crates/state` (`reasonix-state`) | Session store, SQLite surface, checkpoints, memory, inbox, history and usage catalogs. |
| `core/crates/provider` (`reasonix-provider`) | OpenAI-compatible client: request encoding, SSE decode, usage normalization, typed error classification. |
| `core/crates/tools` (`reasonix-tools`) | Tool ABI: `Tool` trait, capability traits, registry, typed refusal identities, built-in tools. |
| `core/crates/ext` (`reasonix-ext`) | MCP clients, plugins, skills, hooks, themes, Extension Protocol v2 surface. |
| `core/crates/agent` (`reasonix-agent`) | Turn spine, approval, seams, request composition, window projection and fold, cancellation, sink, stream. |
| `core/crates/session` (`reasonix-session`) | Hub read side and controller write side: workspaces, listings, turn control and steering, adjudication, memory. |
| `core/crates/tui` (`reasonix-tui`) | Terminal frontend. |
| `core/crates/serve` (`reasonix-serve`) | HTTP/SSE loopback frontend: gate, refusal envelope, broadcaster, SSE, hub routes. |
| `core/crates/acp` (`reasonix-acp`) | ACP protocol surface: frame codecs, JSON-RPC, capabilities, wire DTOs, lifecycle, dispatch. |
| `core/crates/cli` (`reasonix-cli`) | CLI entry: subcommand routing, flags, exit codes. |
| `core/crates/assembly` (`reasonix-assembly`) | Composition root wiring configuration, providers, tools, sessions, and frontends. |
| `core/crates/testkit` (`reasonix-testkit`) | Test-only helpers; dev- or build-dependency only. |
| `core/apps/reasonix` | The `reasonix` binary. |
| `gui/apps/reasonix-studio-host` | Studio loopback host binary. |
| `xtask` | Repository automation: parity ledger, dependency direction, lint ratchet. |
| `gui/desktop-tauri/` | Tauri shell and Vue SPA; own npm and Cargo root, excluded from the kernel `Cargo.lock`. |
| `scripts/` | Release, packaging, credential-leak, golden-record, and CI helper scripts. |
| `docs/` | Contracts, ADRs, design notes, and the parity ledger. |

### Dependency direction

The crate dependency graph and the reason for each edge are fixed in
`docs/adr/0001-crate-layout.md` §4.2. `cargo xtask deps --check` enforces it:
lower crates reach no kernel crate, `reasonix-testkit` is usable only as a
dev- or build-dependency, and `reasonix-studio-host` must not reach
`reasonix-cli`.

## Development workflow

### Build

```bash
cargo build --workspace
cargo build -p reasonix
```

All build output lives under `target/`; no binary lands at the repo root.

### Run tests

```bash
cargo test --workspace
cargo test -p reasonix-tools
cargo test -p reasonix-tools builtin_grep
cargo test -p reasonix-cli --test bare
```

- The first command runs the whole workspace.
- The second limits the run to one crate by package name.
- The third runs one test binary inside that crate, filtered by name prefix.
- The fourth runs one integration test target (`core/crates/<crate>/tests/`).

Isolated user-state fixtures and mock providers come from
`reasonix-testkit` (`Isolation`, `HomeScope`); it is a dev-dependency and is
never linked into a shipped binary.

### Quality gates

Run these before pushing; CI runs the same set over the kernel workspace:

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo xtask parity --check
cargo xtask deps --check
cargo xtask lint
```

- `parity --check` validates `docs/parity/LEDGER.md`; the ledger is the source
  of truth for what the Rust kernel actually does.
- `deps --check` enforces the crate direction graph above.
- `lint` is a ratchet over `xtask/lint-baseline.json`: recorded debt is
  tolerated, new debt fails. `--update` records the current findings; raising
  a recorded budget needs `--allow-widen` with a justification in the PR.

### Isolated dev environment

Point the state root at a throwaway directory for local runs and tests:
`REASONIX_STATE_HOME` (otherwise `REASONIX_HOME`, otherwise the platform
default). Do not develop against a real user state root.

### Cache-first review gate

Any change to the system prompt, tool schemas, or config composition checks
the prefix is byte-stable across a retry, the same transcript produces the
same request, and wall-clock metadata stays out of the transport. See
`REASONIX.md` §Cache-first ordering.

The broader release-level cache-hit check has no Rust gate yet (tracked as a
capability gap).

## Code style

- Library crates define typed errors with `thiserror`; the app binaries own
  process exit codes and user-facing output.
- No `println!` or `eprintln!` in a library crate; output belongs to the CLI
  or app binary.
- Comments follow `REASONIX.md` §Comments: default none, state the current
  constraint, English, short.
- Identifiers and comments are English.
- Unsafe code: the default is `#![forbid(unsafe_code)]`. `reasonix-platform`
  and `reasonix-testkit` use `deny` for their allowed cases; any other
  exception lands under review.

## Making changes

### Adding a built-in tool

Implement the `Tool` trait in `core/crates/tools/src/builtin/` and register it in
the tools registry. The wire contract lives in `docs/contracts/tools.md`.

### Adding or changing a provider

Provider transport lives in `core/crates/provider`; the pricing book is
`reasonix-contract::pricing::rates`. Append a price generation, never edit an
existing one.

### Adding i18n strings

1. Add the field to the shared catalog in `core/crates/core/src/i18n.rs`.
2. Add the value for each supported locale.
3. The catalog-completeness test fails if you miss a locale.

### Updating parity

A behavior change needs a matching row in `docs/parity/LEDGER.md`, with
evidence on a `done` row. `cargo xtask parity --check` validates the row set.

## Commit messages

Use [Conventional Commits](https://www.conventionalcommits.org/):

```
type(scope): summary
```

`type` is `feat`, `fix`, `refactor`, `docs`, `test`, `chore`, or `perf`. The
body explains **why** the change was made, and links the issue when there is
one.

## Submitting changes

This repository carries a single line: `studio` (2.x — Reasonix Studio;
Rust + Vue + Tauri). The upstream 1.x line lives on
[esengine/DeepSeek-Reasonix `main-v2`](https://github.com/esengine/DeepSeek-Reasonix/tree/main-v2)
and takes its fixes there, not here.

- Branch from `studio`; keep the diff to files the change touches.
- The gates above pass locally.
- The PR description carries Cause, Blast radius, Neighbouring behaviours
  tested, and Why this layer.
- One force-push per review round; amend review feedback instead of stacking
  fix-up commits.

## Reporting issues

For a bug, include the reproduction steps, session state, model and provider
configuration, and the relevant log. For a feature request, describe the
problem, the constraint that makes the current behavior wrong, and the
behavior you expect.
