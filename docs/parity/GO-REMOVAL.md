---
owner: @SivanCola
backup: @esengine
status: active
reviewed: 2026-12-20
---

# Go tree removal plan

The Rust kernel carries the product. The Go kernel stays in this repository only
as the porting oracle. The owner has authorized deleting it once every gate it
backs has a recorded disposition.

This document is that record: what leaves, which gate replaces or retires each
capability, in what order, and how to undo it.

Deleting first and discovering a gate afterwards is the failure this plan
exists to prevent. No step below may leave the repository with a gate that used
to block and now silently does not.

## Scope at plan time

Measured on `studio` `3d308aadd` (2026-12-04), reproduced by
`git ls-files '*.go' | wc -l`.

| Path | Files | Fate |
|---|---|---|
| `internal/` | 6104 `.go`, 83 non-Go fixtures | delete with the tree |
| `cmd/` | 125 `.go`, 3 data files | delete with the tree |
| `benchmarks/` | 285 `.go`, 1123 task corpora | delete: every corpus is consumed by a Go runner in the same directory |
| `tools/` | 71 `.go` across repolint, covergate, pricecheck, loopmetrics, relayfake, turnprofile, wiremanifest, workgroupassay, write_heartbeat | gate dispositions below; Go-only corpora deleted |
| `sdk/go/` | 37 `.go` (separate module) | delete: the Go SDK stops being published |
| `examples/` | 5 `.go` plugin examples | delete the `.go` files, keep the kits |
| `docs/embed.go` | 1 | delete; `docs/*.md` stays (the Rust bundle embeds it) |
| total | 6628 `.go` | target: 0 |

Toolchain files that go with it: `go.mod`, `go.sum`, `.golangci.yml`,
`.golangci-version`, `.goreleaser.yaml`, `prod_fast_test`,
`scripts/ci-platform-scope.sh`, the Makefile Go targets, and the Go jobs in
`ci.yml`.

`workers/` is TypeScript and stays. `.migration-backup/wave6-src.tgz` is a
historical archive, not a build input; it stays and is not counted as Go
source.

## What must not vanish

Each gate today, its subject, and its disposition. "Retire" is allowed only
when the subject itself is deleted, and the reason is recorded here.

| Gate | Subject today | Disposition |
|---|---|---|
| `gofmt`, `go vet`, `go build`, `golangci-lint` | Go source | retire with the subject; Rust keeps `cargo fmt --all --check` and `cargo clippy --workspace --all-targets -- -D warnings` (already required in `kernel`) |
| `go test ./...`, `-race`, Windows shards | Go source | retire with the subject; replaced by `cargo test --workspace` on the same three OSes (new required contexts) |
| `govulncheck` | Go modules | replaced by `cargo deny check advisories` in a job that keeps the `govulncheck` context name and reports the same class of finding (vulnerable dependency) |
| repolint: Go-source rules (essay, banner, marker, commented-code, narrative, function-size, complexity, struct-state, refusal-path, error-text, claude-dialect, orphan, process-input, window-state, import layering, layer-order) | Go source | retire with the subject; these rules have no Rust counterpart and none is claimed |
| repolint: `file-size` | Go source line counts | ported to `cargo xtask lint` (`xtask/src/lint/rules.rs`); baseline `limits.file-size=486` |
| repolint: repo-wide rules (stray-file, codeowners, doc-owner, doc-prose, doc-language, release-note) | repo, docs, CODEOWNERS | port to `cargo xtask lint` with `xtask/lint-baseline.json`; the ratchet semantics (recorded debt, new debt fails, `--only`/`--changed`, `--update` needs `--allow-widen` to raise) are preserved |
| repolint: `css-size`, `css-important` | `gui/desktop-tauri/src/styles` | port to `cargo xtask lint`; both budgets are carried into the same baseline |
| repolint: `build-artifact`, `temp-dir`, `flat-view` | Go commands, Go test AST, Go AST | retire with the subject: cargo writes into `target/`, so no command drops a binary at the root; the other two are `go/ast` analyses of Go source |
| repolint: `wire-parity` | Go structs vs desktop TS | port to `cargo xtask lint` with the pairs re-declared against the Rust wire structs; the two directions (sends-but-unreadable, reads-but-unsent) are preserved, over the serialized names (serde `rename` / `rename_all`, at any field visibility), and a declaration whose wire set is not readable from it is reported instead of passed |
| repolint: `frontend-parity` | `go/types` controller ports vs frontends | replaced by `cargo xtask ports`: a static set comparison of serve `.route(...)` registrations against the `gui/desktop-tauri/src/port` call sites; the undriven-route baseline only shrinks. A true call-graph gate remains a later follow-up |
| repolint: `refusal-family`, `tag-parity`, `wireconstants` | Rust/TS refusal codes vs Go | retire the Go half, keep the Rust-side typed-code tests that already pin the identities |
| `covergate` | coverage floors on sensitive Go packages | replaced by `cargo xtask coverage --check` over `core/crates/safety`, `core/crates/platform` and `core/crates/ext`, fed by the scheduled `coverage` workflow's LCOV report and the floors in `xtask/coverage-baseline.json` |
| `pricecheck` | vendor pages vs `internal/contract/pricing/rates.go` | port to `cargo xtask pricecheck` against `core/crates/contract/src/pricing/rates.rs`; stays out of CI, as today |
| `make acp-conformance` | drives the Go `bin/reasonix` | repoint at the Rust `target/release/reasonix` binary |
| `make lint-go`, `lint-install`, `lint-cross`, `lint-update`, `coverage-gate` | Go toolchain | delete the targets; `make lint` becomes `cargo xtask lint` plus clippy |
| `ci.yml` `sdk (os)` | `sdk/go` | retire with the SDK; only the two required stub names (`sdk (ubuntu-latest)`, `sdk (windows-latest)`) are scheduled now, and both leave branch protection in the same window |
| `ci.yml` `test-windows-shards`, `race-shards` | Go test shards | retire; no Rust equivalent is claimed (sharding exists to keep 40-minute Go suites under the limit) |
| CodeQL `go` language | Go | switch the matrix entry to `rust` (`build-mode: none`); keep `javascript-typescript` and `actions` |
| `deploy-*-worker.yml` | TypeScript workers only | unaffected |

Two capabilities do stop being possible and are recorded rather than hidden:
publishing the Go SDK, and redeploying the Go cloud workers. The workers
themselves are TypeScript; the Go binaries they once shipped are gone with the
tree, and a redeploy needs the tree restored from history.

### What the retired rules leave behind

The table above carries one row per rule. These are the facts that outlive it,
recorded here so no reader has to re-derive them, and so the standing
instructions can point at this page instead of restating the disposition.

| Retired rule | What remains true, and where it is enforced |
|---|---|
| `file-size`, `function-size`, `complexity` | These three are **not** unguarded: all of them are live `cargo xtask lint` rules — `file-size` in `xtask/src/lint/rules.rs:220`, `function-size` and `complexity` in `xtask/src/lint/rust.rs:243,254` — over the budgets in `xtask/lint-baseline.json`. Any earlier note calling them retired with the Go tree described the Go linter, not the Rust ratchet. |
| `struct-state` | No Rust field-count counterpart exists. The discipline survives by review: group a guarded type's fields by lifetime into a named sub-state rather than adding one more independent `bool`. |
| `error-text` | The convention stands — classify by typed identity, never by message text — but no Rust lint scans for string matching on an error. Review-held, and stated as a standing rule in `AGENTS.md`. |
| `refusal-path` | The identity still has to cross the wire; it is now carried by typed refusal identities in `reasonix-tools`, `reasonix-serve`, `reasonix-provider` and `reasonix-acp`, pinned by Rust-side typed-code tests. |
| `orphan` | Partly covered by the compiler's unused warnings and clippy `dead_code`. No declaration-orphan gate exists. |
| `window-state` | The window machine lives in `reasonix-agent::window`. No Rust gate fences reads of it outside its owner; review-held. |
| import layering, layer-order | Replaced by `cargo xtask deps --check` over the crate graph in `docs/adr/0001-crate-layout.md`. |
| import ordering | Unguarded. rustfmt enforces no import order within a block. |
| Comment and header prose rules (`essay`, `banner`, `marker`, `narrative`) | `commented-code` is live in the Rust lint (`xtask/src/lint/rust.rs:114`). The rest are review-held under the comment conventions in `AGENTS.md` §Comments. |

## Execution order

Each step is one PR, gates green before merge, no `--admin`, no empty commits.

1. **G1 — this document.** Docs-only; CodeQL is dispatched by hand.
2. **G2 — `cargo xtask lint`.** Port the cross-language rules and the
   ratchet; move the baseline to `xtask/lint-baseline.json`; add the `lint`
   Makefile target. `go run ./tools/repolint` leaves `ci.yml` only after the
   port reports the same findings over the same tree.
3. **G3 — wire parity on Rust pairs.** Re-declare the wire pairs against the
   Rust structs; keep both directions.
4. **G4 — CI and branch protection.** Rewrite the Go jobs into Rust jobs,
   keep the surviving context names, drop `sdk (os)`, `race` and the shard
   jobs from protection in the same window the new contexts first report.
   CodeQL matrix `go` becomes `rust`.
5. **G5 — delete the Go tree.** One mechanical commit: every path in the
   scope table, the toolchain files, the Makefile Go targets.
   - Scan Rust, gui/desktop-tauri, scripts and workflows for references to
     `internal/`, `cmd/`, `benchmarks/`, `tools/` and `examples/*.go`.
   - No surviving file may point at a deleted path.
   - `git ls-files '*.go'` must read 0
   in the merge commit.
6. **G6 — standing docs.** Rewrite root `AGENTS.md` for the Rust layout and the
   Rust gates, update `docs/LANE_OWNERSHIP.md` file ownership, and refresh
   `docs/parity/TRIAGE.md` counts.

## Verification

After G5 the tree must satisfy, on the merge commit:

- `git ls-files '*.go'` prints nothing.
- `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
  `cargo test --workspace`, `cargo xtask parity --check`,
  `cargo xtask deps --check`, `cargo xtask lint` all exit 0.
- `cargo deny check advisories` exits 0.
- The behavior-bearing checks it replaced (`repolint` over the surviving
  tree) report the same findings before and after G5.

## Rollback

The Go tree leaves in single commit G5. Reverting that commit restores every
path, `go.mod`/`go.sum` and the toolchain pins; G1–G4 and G6 are
independently revertible. The last commit that contains the Go tree is
recorded in the G5 PR body so a redeploy of the Go SDK or a worker can name
the exact tree to restore.

## Open follow-ups

- ACP live slice: the stdio loop serves initialize, session lifecycle,
  modes, and config-option options.
- The `session/prompt` turn (the controller/tool kernel from `core/crates/agent`)
  and the provider-kernel model selector are not attached yet.
- The conformance harness probes `session/prompt` and skips turn-driven cases
  while it answers `-32601`; the ACP session/prompt lane removes the
  probe-skips once the turn machine lands.
