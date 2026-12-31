---
owner: @esengine
backup: @SivanCola
status: active
reviewed: 2026-12-20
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
  `GUI/desktop-tauri/`.

## Getting started

```bash
cargo build --workspace
cargo test --workspace
```

The two shippable binaries are `reasonix` (`Core/apps/reasonix`) and
`reasonix-studio-host` (`GUI/apps/reasonix-studio-host`).

## Project structure

| Path | Purpose |
| --- | --- |
| `Core/crates/core` (`reasonix-core`) | Foundational primitives: encoding, file lock/path/util, envvars, i18n, secrets, shell AST, VCS. |
| `Core/crates/contract` (`reasonix-contract`) | Frozen wire and data contracts: event envelopes, provider and tool surfaces, error codes, pricing book. |
| `Core/crates/platform` (`reasonix-platform`) | OS-facing primitives: process/signal, logs, crash report, handles, locks, path cleaning, probe, repair. |
| `Core/crates/config` (`reasonix-config`) | TOML schema, defaults, layering, path roots. |
| `Core/crates/safety` (`reasonix-safety`) | Path validation, shell AST rules, redaction, egress/redirect guards, permission decisions, sandbox seam. |
| `Core/crates/state` (`reasonix-state`) | Session store, SQLite surface, checkpoints, memory, inbox, history and usage catalogs. |
| `Core/crates/provider` (`reasonix-provider`) | OpenAI-compatible client: request encoding, SSE decode, usage normalization, typed error classification. |
| `Core/crates/tools` (`reasonix-tools`) | Tool ABI: `Tool` trait, capability traits, registry, typed refusal identities, built-in tools. |
| `Core/crates/ext` (`reasonix-ext`) | MCP clients, plugins, skills, hooks, themes, Extension Protocol v2 surface. |
| `Core/crates/remote` (`reasonix-remote`) | SSH transport for remote hosts: dial, authentication, jump chain, host-key trust (ADR 0006). Registered empty; the `[remote]` host book stays in `reasonix-config`. |
| `Core/crates/agent` (`reasonix-agent`) | Turn spine, approval, seams, request composition, window projection and fold, cancellation, sink, stream. |
| `Core/crates/session` (`reasonix-session`) | Hub read side and controller write side: workspaces, listings, turn control and steering, adjudication, memory. |
| `Core/crates/tui` (`reasonix-tui`) | Terminal frontend. |
| `Core/crates/serve` (`reasonix-serve`) | HTTP/SSE loopback frontend: gate, refusal envelope, broadcaster, SSE, hub routes. |
| `Core/crates/acp` (`reasonix-acp`) | ACP protocol surface: frame codecs, JSON-RPC, capabilities, wire DTOs, lifecycle, dispatch. |
| `Core/crates/cli` (`reasonix-cli`) | CLI entry: subcommand routing, flags, exit codes. |
| `Core/crates/assembly` (`reasonix-assembly`) | Composition root wiring configuration, providers, tools, sessions, and frontends. |
| `Core/crates/testkit` (`reasonix-testkit`) | Test-only helpers; dev- or build-dependency only. |
| `Core/apps/reasonix` | The `reasonix` binary. |
| `GUI/apps/reasonix-studio-host` | Studio loopback host binary. |
| `xtask` | Repository automation: parity ledger, dependency direction, lint ratchet. |
| `GUI/desktop-tauri/` | Tauri shell and Vue SPA; own npm and Cargo root, excluded from the kernel `Cargo.lock`. |
| `scripts/` | Release, packaging, credential-leak, golden-record, and CI helper scripts. |
| `docs/` | Contracts, ADRs, design notes, and the parity ledger. |

### Dependency direction

The crate dependency graph and the reason for each edge are fixed in the
`## Decision` section of `docs/adr/0001-crate-layout.md`.
`cargo xtask deps --check` enforces it:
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

### Build buckets and disk

Every local build points `CARGO_TARGET_DIR` at a bucket under `%TEMP%`.
`rt-shared` is the main bucket; `rt-shared-b` and `rt-shared-c` exist only while
two or more Rust-heavy lanes compile at the same time. Three buckets is the
ceiling, and a fourth means the lanes are serializing rather than overlapping.

No `target/` directory ever lives inside a worktree, and the frontend toolchain
(pnpm, vite, vitest) gets no bucket at all.

Local lanes set `CARGO_INCREMENTAL=0` inside a bucket, except the single lane
actively editing code, which may keep incremental on in the main bucket.

A cargo lock wait is normal: wait for it instead of opening a new bucket. Only
two waits longer than ten minutes within one wave justify a second bucket, and
that bucket is removed once the lane that needed it lands.

Measure a bucket with `cargo build --workspace` followed by
`cargo test --workspace --no-run` under `CARGO_INCREMENTAL=0`, then record the
size. A bucket stays at or under 25 GB.

At the end of every wave record three numbers: free space on the system drive,
each bucket's size, and the longest lock wait. Free space stays at or above
50 GB; below that, prune before starting anything new.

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
- The fourth runs one integration test target (`Core/crates/<crate>/tests/`).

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
  of truth for what the Rust kernel actually does. It rejects malformed rows,
  duplicate IDs, unknown statuses, any `done`, `blocked`, or
  `intentional-break` row that carries no evidence, reason, or ADR link, and a
  `deferred` row whose Evidence names no `target <version>` strictly later than
  the workspace version in `Cargo.toml`.
- `deps --check` enforces the crate direction graph above.
- `lint` is a ratchet over `xtask/lint-baseline.json`: recorded debt is
  tolerated, new debt fails. `--changed` or `--only <paths>` narrows the
  universe of files it judges; `--update` records the current findings into the
  baseline. Raising a recorded budget needs `--allow-widen` with a justification
  in the PR — a baseline edit that goes unnoticed turns the ratchet into a
  record of today's debt rather than a ceiling on tomorrow's.
- `ports` compares the controller routes mounted in `Core/crates/serve/src`
  against the ports the `GUI/desktop-tauri/src/port` shell drives, both
  directions: a host route no caller drives fails, and so does a shell call site
  — a port verb or a raw `fetch` — that the kernel does not mount. Each side is
  recorded in its own array of `xtask/port-parity-baseline.json`, and those
  arrays only shrink.
- `release` checks that each frontend release line's version identities agree,
  and every violation names its line. It takes no argument, and never tags a
  release or creates a GitHub release.
  - The `studio` line holds the kernel `[workspace.package] version` against the
    versions the Tauri shell carries (`tauri.conf.json`, its `Cargo.toml`, its
    `package.json`) and `release-notes/studio/`.
  - The `tui` line has no manifest here since `docs/adr/0010`: the terminal is
    built upstream, so the command reports the line absent and checks nothing.
  - A line's manifest that is absent from the tree leaves no line to check; once
    it lands, a missing note or mirror is ordinary drift. The lines version
    independently and are never compared across.
- `coverage --check` holds `reasonix-safety`, `reasonix-platform`, and
  `reasonix-ext` to the line-coverage floors in `xtask/coverage-baseline.json`.
  The instrumented report is produced by the scheduled `coverage` workflow
  (`cargo llvm-cov --lcov`), not by this command.
- `cargo deny check` applies the dependency, license, advisory, and registry
  policy from `deny.toml`; the scan runs in the CI `lint` job.

### Lint rules

These are the rules `cargo xtask lint` enforces. The recorded budgets live in
`xtask/lint-baseline.json`; the rule implementations live in
`xtask/src/lint/rules.rs`.

| Rule | What it holds |
| --- | --- |
| `stray-file` | No leftover backup or patch file (`-e`, `.orig`, `.rej`). |
| `codeowners` | Every rule names a primary and a different backup, and matches at least one file. |
| `doc-owner` | A document header's owner and backup match the matching CODEOWNERS rule; `status` is `active` or `deprecated`; `reviewed` is an ISO date. |
| `doc-prose` | A paragraph or list item stays within 500 display columns; a CJK character counts as two. |
| `doc-language` | English is the maintained language; only the three onboarding pages keep a Chinese copy. |
| `release-note` | Group headings, a reference per change, one summary paragraph. |
| `css-size`, `css-important` | The recorded stylesheet budgets hold, and no `!important` declaration lands. |
| `wire-parity` | Each declared kernel-to-desktop pair is compared both directions; a field one side sends and the other cannot read fails, and so does one it reads that nothing sends. |
| `refusal-studio-keys` | Every code `Core/crates/serve/src/refuse.rs` declares has a key in `GUI/desktop-tauri/src/i18n/kernel.ts`, and every worded key a kernel source produces or `xtask/refusal-studio-keys-baseline.json` records — an array that only shrinks, so an entry later produced or unworded fails too. |
| `instruction-budget` | The root instruction file stays under its recorded byte budget, and `## Gates` and `## Sensitive areas` start above the byte the harness truncates at — a silently dropped tail is a false control. |
| `dead-line-ref` | A Markdown `path:line` citation under a declared root names a tracked file and a line inside it — resolved through the file list, not the filesystem, since NTFS reads `core/` as `Core/`. Scope is the root prefix, never the wording; a live line proves the reference, not the claim made at it. |
| `file-size`, `function-size`, `complexity`, `commented-code` | The size and complexity budgets recorded in the baseline. |

### Isolated dev environment

Point the state root at a throwaway directory for local runs and tests:
`REASONIX_STATE_HOME` (otherwise `REASONIX_HOME`, otherwise the platform
default). Do not develop against a real user state root.

### Cache-first review gate

Any change to the system prompt, tool schemas, or config composition checks
the prefix is byte-stable across a retry, the same transcript produces the
same request, and wall-clock metadata stays out of the transport. See
`AGENTS.md` §Cache-first ordering.

The broader release-level cache-hit check has no Rust gate yet (tracked as a
capability gap).

## Code style

- Library crates define typed errors with `thiserror`; the app binaries own
  process exit codes and user-facing output.
- No `println!` or `eprintln!` in a library crate; output belongs to the CLI
  or app binary.
- Comments follow `AGENTS.md` §Comments: default none, state the current
  constraint, English, short.
- Identifiers and comments are English.
- Unsafe code: the default is `#![forbid(unsafe_code)]`. `reasonix-platform`
  and `reasonix-testkit` use `deny` for their allowed cases; any other
  exception lands under review.

## Making changes

### Adding a built-in tool

Implement the `Tool` trait in `Core/crates/tools/src/builtin/` and register it in
the tools registry. The wire contract lives in `docs/contracts/tools.md`.

### Adding or changing a provider

Provider transport lives in `Core/crates/provider`; the pricing book is
`reasonix-contract::pricing::rates`. Append a price generation, never edit an
existing one.

### Adding i18n strings

1. Add the field to the shared catalog in `Core/crates/core/src/i18n.rs`.
2. Add the value for each supported locale.
3. The catalog-completeness test fails if you miss a locale.

### Updating parity

A behavior change needs a matching row in `docs/parity/LEDGER.md`, with
evidence on a `done` row. `cargo xtask parity --check` validates the row set;
the status vocabulary it accepts, `deferred` included, is `AGENTS.md`
§Parity ledger.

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
