# Contributing to Reasonix

Thank you for your interest in contributing to Reasonix! This guide covers
everything you need to get started.

## Prerequisites

- **Rust stable toolchain** (rustup; the version `rust-toolchain.toml` pins)
- **Git** — for version control
- **Node.js 24+ and pnpm 10** (optional) — only if you work on Studio
  (`desktop-tauri/`)

## Getting started

```bash
git clone https://github.com/esengine/DeepSeek-Reasonix.git
cd DeepSeek-Reasonix
cargo build -p reasonix    # builds the CLI binary
cargo test --workspace     # runs the full kernel test suite
```

## Project structure

| Directory | Purpose |
|-----------|---------|
| `apps/reasonix` | CLI entry point (composition root binary) |
| `crates/cli` | Command-line frontend: routing, flags, exit codes |
| `crates/agent` | Agent loop: turns, approvals, budget, cancellation, delegation |
| `crates/session` | Session orchestration above the agent loop |
| `crates/serve` | HTTP/SSE loopback frontend |
| `crates/contract` | Frozen wire and data contracts for the kernel |
| `crates/config` | TOML configuration loading, layering, and precedence |
| `crates/tools` | Built-in tool catalog: schemas, approval, output limits |
| `crates/provider` | Model-backend adapters with streaming and tool-call support |
| `crates/ext` | Extensions: MCP, plugins, skills, hooks, themes |
| `crates/state` | SQLite-backed session state: schema, migrations, leases, checkpoints |
| `crates/safety` | Security invariants: path rules, shell AST safety, redaction, SSRF guards |
| `crates/platform` | OS-facing platform primitives: process, signal, log, crash, app identity |
| `crates/assembly` | Composition root wiring the kernel into runnable binaries |
| `apps/reasonix-studio-host` | Studio kernel host behind a loopback socket |
| `apps/studio-manifest` | Studio release `latest.json` manifest generator |
| `desktop-tauri/` | Studio: the Tauri shell and the Vue SPA it serves (own npm + Cargo roots) |
| `docs/` | Engineering spec, migration guide |

### Dependency direction

```
cli → {agent, ext, config} → {tools, provider}
```

The crate layering is enforced by `cargo xtask deps`; parents never import
children.

## Development workflow

### Building

```bash
make build          # cargo build --release -p reasonix
make test           # cargo test --workspace
make lint           # cargo clippy --workspace --all-targets -- -D warnings + cargo xtask lint
make fmt            # cargo fmt --all
make hooks          # install git hooks (pre-push runs fmt and clippy)
```

### Isolated development environment

A source-built binary shares no on-disk state with a stable release when launched
with `REASONIX_HOME` set. This gives each build its own self-contained directory
tree — config, credentials, sessions, cache, skills, commands, hooks, and
desktop tab state — so the two builds never interfere:

**CLI**

```bash
REASONIX_HOME=/tmp/reasonix-dev cargo run -p reasonix
# or after building:
#   REASONIX_HOME=/tmp/reasonix-dev ./target/release/reasonix
```

**Studio**

```bash
REASONIX_HOME=/tmp/reasonix-dev-isolated make studio
```

On Windows, use `$env:REASONIX_HOME` in PowerShell or `set REASONIX_HOME=` in
Command Prompt; the binary extension is `.exe`.

The directory is empty on first launch; the app behaves exactly like a fresh
install. Every subsequent write — config saves, credential storage, session
logs — stays under `REASONIX_HOME`. Legacy migration, OS-home convention
directory scanning, and all other fallback paths are skipped so no production
data leaks in or out.

### Cache-first review gate

Reasonix treats high prompt-cache hit rate as product behavior. Changes that
touch provider-visible system prompt construction, memory prefix, output styles,
skill index behavior, default tool surfaces, tool schemas, provider request
serialization, compaction, or MCP/tool registration need explicit cache review.

For these changes:

- Keep system prompt changes low-frequency and require explicit review.
- Say in the PR what the change does to the provider-visible prefix, and why
  that cost is worth paying.
- Prefer focused guard tests near the changed surface. The broader release-level
  cache-hit check has no Rust gate yet (tracked as a capability gap).

### Running tests

```bash
cargo test --workspace                              # all tests
cargo test -p reasonix-agent                         # one crate, verbose with -v
cargo test -p reasonix-tools grep                    # one test name filter
```

Shared test utilities live in `crates/testkit`; test-only code must never be
linked into shipped binaries.

### Code style

- `cargo fmt --all --check` and `cargo clippy --workspace --all-targets -- -D warnings`
  are enforced by CI — format and lint before committing
- Follow existing patterns: propagate errors with `thiserror`/`anyhow` and `?`
- Library code never calls `std::process::exit` or prints to stdout/stderr
- Only the CLI and `main` binaries decide exit codes and user-facing messages
- Public items must have doc comments

### Commit messages

Follow [Conventional Commits](https://www.conventionalcommits.org/):

```
feat(glob): add ** recursive pattern support
fix: replace silent error discards with structured logging
test(event): add comprehensive unit tests for event crate
docs: add CONTRIBUTING.md
ci: wire cargo clippy and the advisory scan
```

## Adding a new built-in tool

1. Add the tool under `crates/tools/src/builtin/`
2. Implement the tool trait the catalog expects: name, description, schema,
   read-only flag, execution
3. Register it in the built-in catalog
4. Add tests beside the implementation or in the crate's `tests/` directory
5. The tool is available once the catalog registers it

## Adding a new model provider

(For MCP tool servers see `crates/ext` instead — that's a different layer.)

1. Add the adapter under `crates/provider/src/`
2. Implement the provider trait: name, streaming
3. Register the adapter under its config `kind`
4. The provider is available from config with `kind = "mykind"`

## Adding i18n strings

1. Add the field to the shared catalog in `crates/core/src/i18n.rs`
2. Add the value for each supported locale
3. The catalog-completeness test fails if you miss a locale

## Submitting changes

This repository carries a single line: `studio` (2.x — Reasonix Studio;
Rust + Vue + Tauri). The upstream 1.x line lives on
[esengine/DeepSeek-Reasonix `main-v2`](https://github.com/esengine/DeepSeek-Reasonix/tree/main-v2)
and takes its fixes there, not here.

1. Fork the repository
2. Create a feature branch from `studio`
3. Make your changes with tests
4. Ensure `cargo test --workspace` passes
5. Ensure `cargo fmt --all --check` shows no changes
6. Submit a pull request to that same branch

## Pull request policy

**Related changes.** If you have several related changes of one pattern, a
tracking issue plus one pull request is easiest to review.

**Issue first for features.** A change that adds behaviour rather than fixing a
defect should link an issue the maintainers have agreed to before the work
starts. A fix for a reproducible defect may open directly, with the failing test
in the PR. Documentation-only and test-only PRs are reviewed at lower priority.

**Review tiers.**

- Changes under the `sensitive:` paths declared in `REASONIX.md` get a full
  review plus a security review, regardless of author.
- Every PR carries the four sections of the PR template: Cause, Blast radius,
  Neighbouring behaviours tested, Why this layer.
- The new test must fail without the change.
- A UI change (`desktop-tauri/src` or the website pages) fills the
  template's UI section: screenshots before and after, light and dark, wide
  and phone width.
- The same section carries the line "Entries moved, hidden or removed".
- Hiding or removing a visible control needs a linked issue and a release-notes
  line naming it, and updates `docs/STUDIO_PARITY.md` for a 1.x feature.
- Review holds these; no check reads them.

**Transparency.** The PR template has an optional checkbox for disclosing AI
assistance. It is for transparency only and does not change how a change is
reviewed.

## Reporting issues

Open an issue on GitHub with:
- Which line (1.x or 2.x) and the exact version
- Steps to reproduce
- Expected vs actual behavior
- Rust version and OS
- Relevant logs or error messages

## License

This project is licensed under GPL-3.0-only; see `LICENSE` and `NOTICE`. By
contributing, you agree that your contributions are licensed under the same
terms.
