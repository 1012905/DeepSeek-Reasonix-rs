---
owner: @SivanCola
backup: @esengine
status: active
reviewed: 2026-12-05
---

# Go tree removal — path dispositions

`GO-REMOVAL.md` records what each gate becomes. This annex records what each
path becomes, so the deleting commit is written from a list rather than from
memory.

It was produced by reading the tree, not by sampling it: every claim below was
checked against `git ls-files` and against the Rust, desktop, script and
workflow code that reads the path.

Counts are measured on `studio` at the 0.9.0 release commit (`9469cf0b4`), after
the asset relocation that moved every still-consumed fixture out of the Go tree.

| Top directory | `.go` | non-Go | After this plan |
|---|---|---|---|
| `internal/` | 6104 | 83 | empty |
| `cmd/` | 125 | 3 | empty |
| `benchmarks/` | 285 | 1123 | empty |
| `tools/` | 71 | 37 | empty |
| `sdk/go/` | 37 | 11 | empty; `sdk/` removed |
| `examples/` | 5 | 44 | kits survive under `docs/examples/plugins/` |
| `docs/embed.go` | 1 | 0 | deleted; `docs/*.md` stays |
| total | 6628 | 1301 | `git ls-files '*.go'` reads 0 |

## Legend

- **DELETE** — nothing outside the deleting set reads it.
- **MOVE:** — still read by Rust, desktop, CI, packaging or user-facing docs;
  the destination follows the conventions of the tree that receives it.
- **KEEP:** — stays where it is.

## `internal/`

The Go kernel itself. Every `.go` file deletes. The 83 non-Go files were the
only ones that needed a decision.

| Group | Files | Disposition |
|---|---|---|
| `internal/frontend/serve/login.html` | 1 | DELETE: byte-identical copy already embedded by `core/crates/serve/src/password.rs` |
| `internal/frontend/serve/logo-wordmark.svg` | 1 | DELETE: byte-identical copy at `gui/desktop-tauri/src/assets/` |
| `internal/frontend/serve/testdata/trace_readings.json` | 1 | DELETE: byte-identical copy at `gui/desktop-tauri/src/e2e/fixtures/` |
| `internal/contract/agentcomposition/{builtins,builtin-revisions}.json` | 2 | DELETE: byte-identical copies at `core/crates/contract/src/agentcomposition/`; desktop imports were repointed there |
| Package testdata (`assembly/boot`, `contract/config`, `ext/extension`, `ext/installsource`, `ext/market`, `frontend/cli`, `model/openai`, `platform/browser`, `platform/computer`, `platform/lsp`, `runtime/agent/perseveration`, `tools/builtin`) | 37 | DELETE: fixtures of deleted Go tests; no Rust, desktop, script or workflow reader |
| Nine theme JSONs and twelve `*.webp` assets under `ext/theme/builtin/` | 21 | DELETE: prose-only documentation subject; the two themes the desktop mock does read were relocated by the asset PR |
| `ext/skill/builtincontent/reasonix-guide/SKILL.md` | 1 | DELETE: recorded capability gap below |
| `ext/modhost/host/host.mjs` | 1 | DELETE: named only in `docs/contracts/host.md` prose |
| `runtime/guardian/guardian_policy.md` | 1 | DELETE: its only surviving reference is a baseline entry, pruned here |
| other package testdata and fixtures | 17 | DELETE |

## `cmd/`

| Group | Files | Disposition |
|---|---|---|
| `cmd/reasonix`, `cmd/reasonix-studio-host` | 125 `.go` | DELETE: the Rust CLI is `core/apps/reasonix`; the Tauri host is built by `cargo build -p reasonix-studio-host` from `gui/desktop-tauri/tools/build-host.mjs` |
| `cmd/e2ebench` and its two goldens | `.go` + 2 | DELETE: Go-only A/B harness; no Rust runner reads the goldens |
| `cmd/studio-manifest` and `arch.json` | `.go` + 1 | DELETE: the release manifest generator is ported to the Rust CLI in this change (see below) |

## `benchmarks/`

| Group | Files | Disposition |
|---|---|---|
| `benchmarks/realrepo`, `benchmarks/e2e`, `benchmarks/compaction`, `benchmarks/catalog-detector` | 285 `.go` + 1123 corpora | DELETE: every corpus is consumed by a runner in the same directory |

The corpora are not recoverable from the working tree after this change. They
stay reachable in history at `9469cf0b4`; a Rust benchmark harness that wants
them restores them deliberately.

## `tools/`

| Group | Files | Disposition |
|---|---|---|
| `repolint` | 58 `.go` + `baseline.json` | DELETE: the surviving rules and their recorded debt live in `cargo xtask lint` and `xtask/lint-baseline.json` |
| `covergate` | 2 `.go` + `baseline.json` | DELETE: recorded gap, no Rust coverage floor yet |
| `pricecheck` | 4 `.go` + 4 vendor pages | DELETE: recorded gap; a Rust port needs re-captured fixtures |
| `wiremanifest` | 1 `.go` | DELETE: the committed `eventwire_manifest.json` stays; regeneration is a recorded gap |
| `acp-conformance` | `.go` + 5 Node files | DELETE: the harness is repointed at the Rust binary by the conformance workflow decision, and the Node files move with it |
| `loopmetrics`, `trajectory`, `turnprofile`, `relayfake`, `workgroupassay`, `write_heartbeat` | 32 `.go` + 26 non-Go | DELETE: local experiment and analysis tools; no crate, script or workflow reads them |

## `sdk/go` and `examples/`

| Group | Files | Disposition |
|---|---|---|
| `sdk/go/` | 48 | DELETE: the Go SDK stops being published; `sdk/` holds nothing else |
| Nine plugin kits under `examples/` | 39 | MOVE: `docs/examples/plugins/<kit>/`, and the docs that link them are repointed |
| Five kit `.go` files | 5 | DELETE with the kernel |

## Toolchain and repository files

| File | Fate |
|---|---|
| `go.mod`, `go.sum` | DELETE |
| `.golangci.yml`, `.golangci-version` | DELETE: clippy and fmt are already required |
| `.goreleaser.yaml` | DELETE: no workflow invokes it; the CLI release path is a recorded gap |
| `prod_fast_test` | DELETE: stale wrapper around an untracked script |
| `Makefile` Go targets (`build`, `vet`, `fmt`, `lint`, `lint-go`, `lint-install`, `lint-cross`, `lint-update`, `check`, `coverage-gate`, `coverage-gate-update`, `pricecheck`, `sdk-test`, `sdk-test-race`, `cross`, `acp-conformance`) | Rewritten to `cargo`/`cargo xtask` equivalents or deleted |
| `.githooks/pre-push` | `go vet` and `go run ./tools/repolint` become `cargo clippy` and `cargo xtask lint` |
| `.github/CODEOWNERS` `/sdk/` rule | DELETE: matches nothing after the tree leaves, and the codeowners rule would flag it |
| `.github/govulncheck-allowlist.txt` entry for `GO-2026-6278` | DELETE: the allowlisted package leaves with the tree |
| `scripts/ci-platform-scope.sh` and its test | DELETE: the classifier keys on `.go` files and `//go:build` tags |
| `scripts/cache-guard.sh`, `scripts/version-ab.sh` | DELETE: both drive `go test`/`go build` |
| `scripts/record-golden.mjs`, `npm/build.mjs`, `scripts/credential-leak-check.mjs` | Repointed at `cargo build -p …` / `cargo test` |
| `.github/workflows/{ci,acp-conformance,e2e-bot,studio-tauri,release-studio-tauri}.yml` | Go steps removed; `ci.yml` and `codeql.yml` were rewritten by the CI change |
| `xtask/lint-baseline.json` | Five recorded budgets that name deleted paths are pruned; every surviving budget keeps its weight |

## Capability gaps this change records rather than hides

- **Coverage floors.** `covergate` held floors on sensitive packages; no Rust
  coverage gate exists. The follow-up is a gate over `core/crates/safety`,
  `core/crates/platform` and `core/crates/ext`.
- **Wire manifest regeneration.** The manifest stays and its parity tests stay;
  regenerating it after a wire change needs a Rust generator.
- **Frontend parity.** Retired `go/types` analysis, unchanged from
  `GO-REMOVAL.md`.
- **Vendor price check.** No CI coverage today; the local check leaves.
- **CLI and npm packaging.** `npm/build.mjs` and the archive checks were built
  around the Go binary and are repointed at `cargo build --release -p reasonix`
  in this change; cross-platform archive production is a separate follow-up.
- **Built-in guide skill.** `ext/skill/builtincontent` prose has no Rust reader;
  if the kernel later offers a built-in guide, it is re-authored rather than
  restored.

## Verification

On the merge commit:

- `git ls-files '*.go'` prints nothing.
- `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -D warnings`,
  `cargo test --workspace`, `cargo xtask parity --check`,
  `cargo xtask deps --check`, `cargo xtask lint` all exit 0.
- `cargo xtask lint --strict` reports the same findings over the surviving tree
  that the Go gate reported, minus the deleted subjects.
- The dependency edge count is re-recorded in `docs/kernel-rs/AGENTS.md` §4.2
  and `docs/adr/0001-crate-layout.md`.
