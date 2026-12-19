# Reasonix project memory

This file is loaded into every session's system prompt (the cache-stable
prefix), so keep it concise and durable — it is the project's standing
instructions to the agent. A rule stated here must be checkable: it names the
crate, gate, or test that holds it.

The loader reads `REASONIX.md`, `AGENTS.md`, `CLAUDE.md` in that order and
loads each that exists (`Core/crates/state/src/instruction/resolver.rs:11`), so
a root `REASONIX.md` must not be reintroduced beside this file.

## Workspace layout

The kernel is a Cargo workspace under `Core/crates/`; the two shippable binaries
live in `apps/`, and repository automation lives in `xtask/`. The Tauri shell
and its Vue SPA are `GUI/desktop-tauri/`, their own npm and Cargo root, excluded
from the kernel `Cargo.lock`. Release, packaging, and CI helper scripts are
under `scripts/`.

Product roots are uppercase: `Core/`, `GUI/`, `TUI/` (`docs/adr/0005`). Dated
records — `docs/adr/**`, `docs/parity/**`, `release-notes/**` — keep the casing
they were written with; do not capitalize history. The enforcer is
`scripts/tree-case-gate.test.mjs`, which checks opened paths and skips `.md`.

The crate dependency graph and the reason for every edge are frozen in
`docs/adr/0001-crate-layout.md` §4.2; do not restate the graph here.
`cargo xtask deps --check` walks every member manifest against that graph and
fails closed on an unregistered package or a disallowed edge.

| Crate | Role |
| --- | --- |
| `reasonix-core` | Foundational primitives: encoding, file lock/path/util, envvars, i18n, secrets, shell AST, VCS. Depends on no domain crate. |
| `reasonix-contract` | Frozen wire and data contracts: event envelopes, provider and tool surfaces, error codes, the pricing book. The compatibility surface. |
| `reasonix-platform` | OS-facing primitives: process and signal, logs, crash report, handles, locks, path cleaning, probe and repair. |
| `reasonix-config` | TOML schema, built-in defaults, layering, and the path roots every crate resolves through. |
| `reasonix-safety` | Path validation, shell AST rules, redaction, egress and redirect guards, permission decisions, the sandbox seam. |
| `reasonix-state` | Persistent session state: session store, SQLite surface, checkpoints, memory, inbox, history catalog, usage catalog. |
| `reasonix-provider` | OpenAI-compatible client: request encoding, SSE decode, usage normalization, typed error classification. rustls only. |
| `reasonix-tools` | Tool ABI: the `Tool` trait and capability traits, the per-run registry, typed refusal identities, and the built-in tools. |
| `reasonix-ext` | Extension system: MCP clients, plugins, skills, hooks, themes, and the Extension Protocol v2 surface. |
| `reasonix-agent` | Agent loop: turn spine, approval orchestration, seams, request composition, window projection and fold, cancellation, sink, stream. |
| `reasonix-session` | Hub read side and controller write side: workspace list and tree, session listings, turn control and steering, adjudication, memory. |
| `reasonix-tui` | Terminal user interface frontend. |
| `reasonix-serve` | HTTP/SSE loopback frontend: gate, refusal envelope, broadcaster, SSE transport, hub routes. |
| `reasonix-acp` | ACP protocol surface: frame codecs, JSON-RPC, capabilities, wire DTOs, lifecycle, dispatch. |
| `reasonix-cli` | CLI entry: subcommand routing, flags, exit codes; dispatches to the sibling frontends. |
| `reasonix-assembly` | Composition root wiring configuration, providers, tools, sessions, and frontends into the runnable binaries. |
| `reasonix-testkit` | Test-only helpers; dev- or build-dependency only, exempt from direction rules. |
| `Core/apps/reasonix` | The `reasonix` binary. |
| `GUI/apps/reasonix-studio-host` | Studio loopback host binary; it must not reach the CLI crate over any path. |

## Gates

Run these before every commit; CI runs the same set over the kernel workspace:

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo xtask parity --check
cargo xtask deps --check
cargo xtask lint
```

- `cargo xtask parity --check` validates `docs/parity/LEDGER.md`: malformed rows, duplicate IDs, unknown statuses, and done/blocked/break rows without evidence. The ledger is the source of truth for rewrite progress.
- `cargo xtask deps --check` enforces the crate direction graph from ADR-0001 §4.2, including the forbidden reach `reasonix-studio-host -> reasonix-cli`.
- `cargo xtask lint` is the standards ratchet over `xtask/lint-baseline.json`: recorded debt is tolerated, new debt fails. `--changed` or `--only <paths>` narrows the universe; `--update` records the current findings, and raising a recorded budget needs `--allow-widen` with a justification in the PR.
- `cargo xtask ports` compares the controller routes mounted in `Core/crates/serve/src` against the ports the `GUI/desktop-tauri/src/port` shell drives, both directions: a host route no caller drives and a shell call site — a port verb or a raw `fetch` — that the kernel does not mount fail unless recorded in their own array of `xtask/port-parity-baseline.json`, which only shrinks.
- `cargo xtask release` checks that each frontend release line's identities agree, and every violation names its line: the `studio` line holds the kernel `[workspace.package] version` against the versions the Tauri shell carries (`tauri.conf.json`, its `Cargo.toml`, its `package.json`) and `release-notes/studio/`; the `tui` line holds `TUI/rikka/Cargo.toml` against `release-notes/tui/`.
  - A line's manifest that is absent from the tree leaves no line to check; once it lands, a missing note or mirror is ordinary drift. The lines version independently and are never compared across. The command takes no argument, and never tags a release or creates a GitHub release.
- `cargo xtask coverage --check` holds `reasonix-safety`, `reasonix-platform`, and `reasonix-ext` to the line-coverage floors in `xtask/coverage-baseline.json`; the instrumented report is produced by the scheduled `coverage` workflow (`cargo llvm-cov --lcov`).
- `cargo deny check` applies the dependency, license, advisory, and registry policy from `deny.toml`; the scan runs in the CI `lint` job.

Rules the lint gate enforces:

- `stray-file`: no leftover backup or patch file (`-e`, `.orig`, `.rej`).
- `codeowners`: every rule names a primary and a different backup, and matches at least one file.
- `doc-owner`: a document header's owner and backup match the matching CODEOWNERS rule; `status` is `active` or `deprecated`; `reviewed` is an ISO date.
- `doc-prose`: a paragraph or list item stays within 500 display columns; a CJK character counts as two.
- `doc-language`: English is the maintained language; only the three onboarding pages keep a Chinese copy.
- `release-note`: group headings, a reference per change, one summary paragraph.
- `css-size`, `css-important`: the recorded stylesheet budgets hold, and no `!important` declaration lands.
- `wire-parity`: each declared kernel-to-desktop pair is compared both directions; a field one side sends and the other cannot read fails, and so does one it reads that nothing sends.

A green gate and a merge verdict are different readings of the same run, and both are read wrong: `mergeable_state`, which endpoint reports which contexts, and how the required set is changed are recorded in `docs/CI_MERGEABILITY_RUNBOOK.md`.

### Build buckets and disk

Every local build points `CARGO_TARGET_DIR` at a bucket under `%TEMP%`: `rt-shared` is the main bucket, and `rt-shared-b` / `rt-shared-c` exist only while two or more
Rust-heavy lanes compile at the same time. Three buckets is the ceiling; a fourth means the lanes serialize instead. No `target/` directory ever lives inside a
worktree, and the frontend toolchain (pnpm, vite, vitest) gets no bucket at all.

A bucket stays at or under 25 GB. `[profile.dev]` and `[profile.test]` set `debug = 0` in the root manifest for this reason; when a panic stack needs line numbers
for one run, pass `-Cdebuginfo=1` through `RUSTFLAGS` for that run rather than re-enabling debug info for everyone.

Local lanes set `CARGO_INCREMENTAL=0` inside a bucket, except the single lane actively editing code, which may keep incremental on in the main bucket. A cargo lock
wait is normal: wait for it instead of opening a new bucket. Only two waits longer than ten minutes within one wave justify a second bucket, and it is removed once
that lane lands.

Measure a bucket with `cargo build --workspace` followed by `cargo test --workspace --no-run` under `CARGO_INCREMENTAL=0`, then record the size. At the end of
every wave record three numbers: free space on `C:`, each bucket's size, and the longest lock wait. Free space stays at or above 50 GB; below that, prune before
starting anything new.

## Architecture guarantees

### Cache-first ordering

The request composer (`reasonix-agent::compose`) builds one cache-stable
prefix — system prompt and tool schemas — followed by the transcript's
provider projection. Retries replay the exact request the seam returned;
DeepSeek's prefix cache keys on these bytes, so wall-clock metadata never
crosses the transport. Never mutate the prefix mid-session: ordinary memory
and skill writes ride the turn tail. Pinned memory bodies are the declared
exception, because pinning is a request to pay one cold start.

### Event wire

Kernel events speak the shared frontend JSON contract in
`reasonix-contract::eventwire`; `eventwire_manifest.json` is the field-set
authority both parity gates read. Pairs are declared in the wire-parity table,
never inferred: spelling alone does not make a mirrored contract from a struct
that merely carries JSON tags.

### Trust domain

Three sets are kept apart because conflating them turns a performance number
into a security claim: **VerificationRelevant** (state that can change whether
a delivery claim holds), **Observable** (state the host can reconcile after an
action, so it can say what that action did), **HostProtected** (state a
capability or sandbox boundary makes unwritable). The invariant is
`Writable ∩ VerificationRelevant ⊆ Observable ∪ HostProtected`: any state
that can both be modified by an action and influence the delivery claim must
either be observable by the host or protected from modification by host-
enforced boundaries. An incomplete observation never establishes scope.

Effects and state answer different questions and never stand in for each
other: observation proves what an action did, verification proves what the
resulting state satisfies. A mutation is settled only by observation, never
by a check that ran afterwards. Which rows of this model are ported on which
platform is recorded in the parity ledger; do not restate a coverage claim
here that the ledger does not back.

#### Observable today

The bounds below describe what the host can actually observe today; this is
not a restatement of the invariant, and moving a number here must not move the
promise.

- The workspace walk covers the workspace and every granted extra root
  recursively, skipping VCS store directories. It reports `complete` only below
  50k files in total; over that, or past a walk error, it establishes nothing
  and the mutation stays unproven.
- Symlinks are recorded by `lstat`, so a write through one lands outside what
  the walk compares; confining the resolved target is the sandbox's job.
- The sandbox confines writes to the workspace, the configured extras, the
  session temp, and the toolchain caches on macOS and Linux.
- On Windows, a user-enabled write-restricted token bounds the *creation* of
  files (create, append, overwrite, `mkdir`, HKCU writes, global git config,
  writes through links). Deleting or renaming an existing file is not bounded
  there; with the setting off, nothing the host enforces bounds `Writable`.
- Caches a command may write can be poisoned for the user's later
  unsandboxed builds, on every platform.
- The governed host authorities are a named set: ssh-agent, docker, podman.
  DBus, Wayland, X11, gpg-agent, keyrings, and arbitrary sockets stay
  reachable, so the claim is "these endpoints are governed", never "host IPC
  is isolated".

`stateEpoch` tracks host-observed mutations, not an exact filesystem snapshot;
unobserved external writers are a gap shared by the whole verification model.
A captured criterion may be superseded only by authority outside
execution-mutable state: the current workspace, its tests, and the agent itself
cannot authorize supersession.

Two gaps follow and are open, not decided: a build that reads `.git` makes VCS
state VerificationRelevant while the scan skips it, and on Windows a symlink out
of the workspace is neither observed nor protected. Closing either means
widening observation or narrowing writability — never widening what a check is
taken to prove.

### Sandbox dimensions

`HostProtected` refines into three independent protection dimensions. Their
separation is empirical: measured bypasses showed protection on one dimension
cannot be assumed to imply protection on another.

- **Integrity** — what host state may be mutated. Expressed by write roots.
- **Confidentiality** — what host information may be observed. Expressed by read roots.
- **Authority** — what host capabilities may be exercised without possessing their secrets. Expressed by the governed host-authority set.

`ReadOnly` is an Integrity property only; it makes no Confidentiality or
Authority claim. Network transport and host authority are independent even
when a backend primitive conflates them; filesystem visibility is not
authority, and possession is not authority. A protection claim exists only
where a backend has a demonstrated enforcement primitive for that dimension.
Unsupported dimensions stay explicitly unsupported: a claim that outruns its
enforcement is worse than an absent one, because it is believed.

The sandbox seam (`reasonix-safety::sandbox::Spec`) carries write roots,
network, egress route, session temp, and the OS backend. A spec asking for
enforcement with no backend wired stays refused by the caller — fail-closed,
never a silent unconfined run.

### Parity ledger

`docs/parity/LEDGER.md` carries one row per acceptance-testable behavior.
Statuses are `todo`, `wip`, `done`, `blocked`, `intentional-break`. A `done`
row needs evidence (a test name or a reproducing command); `blocked` needs a
reason; an `intentional-break` row links an ADR. The ledger, not this file, is
the record of what the Rust kernel actually does.

## Standing rules

- Shared seam, not a frontend. Add behavior to the kernel the frontends inherit. The controller write side is `reasonix-session`; the composition root is `reasonix-assembly`; the Studio host reaches the kernel only through assembly.
- Judgements read structure, never wording: shell ASTs (`reasonix-core::shellparse`), types, contracts, tool schemas. Phrase tables and message sniffing have been retired in batches because each misfires on real input, and a misfiring judgement inside a gate is worse than no gate. Security allow-lists are the exception and stay. Something that can only be built by matching words does not get built — say what is missing instead of guessing.
- Error identity: what a caller must tell apart carries an identity — a typed code or an enum variant — never a sentence. Only the producer knows whether a deadline expired rather than a socket closed, and a message is where that knowledge goes to die. Classification by `to_string().contains(...)` is banned. Refusal and error identities live in `reasonix-tools::refusal`, `reasonix-serve::refuse`, `reasonix-provider::error`, and `reasonix-acp::errors`.
- Whoever first knows why an operation failed owns its class. A transport status is not a domain identity, and a display string is not a classification; past that boundary a layer may project the class, never re-derive it. Domain, internal, and dependency are three answers with three different things to do next.
- Failure attribution is host-owned state. When the host can determine why an operation failed or stopped — truncation, timeout, unavailable context, dependency skipping, policy refusal, output spill, argument parsing — that cause goes to the model. Surfacing only the downstream symptom leaves it to invent one, and the invented rule outlives the incident.
- A host-owned identity has to cross the model-visible boundary. Stable step ids, typed error codes, boundary causes — anything the host expects the model to cite — must appear wherever that state is rendered for it. Canonical dynamic state stays out of the cache-stable prefix; project the identities needed to act on it at the turn tail.
- A metric is its definition, not its name. Before a number becomes a finding, state what it counts, from which anchor, over which population, and what it excludes. A number without those four lines is an observation, not a result.
- A constructed state is not a reachable one. Before a destructive test or counterfactual is reported as a defect, say who in production produces that state, through which transitions, across which persistence boundary, under whose authority, and whether a real run has reached it. Severity is reachability times frequency times authority, not "can be bypassed".
- Performance features land with an effect test at their final boundary: assert what actually reaches the provider request, frontend sink, or trajectory through the real assembly. Component correctness is not system effectiveness.
- Delegation. The spawn card, argument contract, validation, result shape, and pagination live in `reasonix-tools::builtin::delegate`; the real child loop, transcript store, and parent-session lineage check sit behind seams the assembly binds. The profile/grant/context/scheduler separation is not yet pinned by a Rust boundary test.
- A brief states what must hold and which bytes are the oracle, never a primitive's internals. A construction passed down as fact in a brief was wrong, and the lane only landed by following the published bytes: the prehash is BLAKE2b-512 of the artifact, and the global leg signs `S || sc` under `PK || sc` — not a hash of the key. Say what must be true and name the fixture that decides it; the byte-level definition lives in `docs/UPDATE.md`.

## Comments

Default is none — the code is the truth. Write one only when the **why** is
non-obvious: a hidden constraint, a workaround anchored to something
verifiable, an invariant the type system cannot express, or an external-
protocol quirk.

A comment states the constraint that holds now. It does not narrate how the
code got here: a reader who has never seen an earlier version must lose
nothing, and past tense about this code's own behavior is the tell. An
external protocol's history is not. The incident behind a rule belongs in the
commit message.

- **English, always** — every comment, in every other language the tree is written in.
- Every other comment: ≤3 lines. Struct-field and trailing `//`: 1 line.
- Never: restatements of the code, phase/stage narrative, incident or conversation history, section banners, commented-out code, `@param` lists.
- `TODO(#nnn):` and `HACK(#nnn):` need the issue anchor. `FIXME` is banned.
- **Stylesheets carry none.** A rule's selector and its declarations are the whole statement. What a CSS comment would have said goes to the component it constrains, or to the stylesheet's companion document.

The file-size, function-size, complexity, and struct-field budgets the old Go
linter ratcheted are retired with that tree; see "Retired rules and
dispositions" below. The comment conventions above are held by review unless
the lint gate above covers them.

## Context projection

Canonical dynamic state — the skill registry, the memory store — lives in its
own owner, and what the model sees is a projection of it onto each request.

- **Prefix ownership.** Only declared prefix configuration may move the cache-stable prefix; ordinary memory writes, skill writes, and runtime facts ride the turn.
- **Projection freshness.** When canonical state changes, the next eligible turn carries the new projection or can say why it is not owed. "Right after a fold, or in the next session" is not an answer.
- **Projection ownership.** Whoever owns a dynamic fact owns the invalidation that makes its projection owed again. A projection kept fresh because every writer remembered to announce itself is one forgotten call from stale.
- **Determinism.** The same canonical state and the same projection state produce byte-identical model-visible bytes.
- **Detection is semantic.** Freshness may not rest on writer notification, on mtime, or on which call path made the change. A change no projection renders is not a change.

A block is settled only once the turn carrying it reaches the runner: a turn
blocked by a hook or refused by an extension after composing put those bytes
nowhere. A projection that has become empty is still owed once — otherwise the
block the model already has goes on reading as current.

## Memory

- Standing instructions are hierarchical: committed/shared `REASONIX.md`, `AGENTS.md`, `CLAUDE.md`; personal `*.local.md` variants; matching files in ancestor directories; and user-global files under the memory state root (`REASONIX_STATE_HOME`, otherwise `REASONIX_HOME`, otherwise the platform default). All distinct supported files in a directory load; `AGENTS.md` is not merely a fallback.
- `@path` on its own line imports another file's contents, confined to the import roots; cycles and symlink escapes are rejected.
- `#<note>` in chat quick-adds an always-on instruction. The `remember` tool instead saves a fallible background fact (frontmatter file + `MEMORY.md` index). Fact `type` classifies content; independent `scope` controls whether it is project-only (the default) or explicitly global.
- The saved-fact index stays out of the stable prefix and is reached through the `memory` tool; pinned bodies and global user/feedback bodies load into it, the latter as lower-priority compatibility guidance. The current turn receives a tail note.

## Notes

One tool call costs one model round trip, so calls that do not depend on each
other belong in the same round: several reads, edits to different files, a
check after the edit that enables it.

## Vendor rates

Official list prices live in one place: the rate book in
`reasonix-contract::pricing::rates`, oldest generation first, the last being
what a model charges today. A price change is an **append, never an edit** —
the superseded rate is what lets an installed config be recognized as holding
one of ours and brought forward, instead of quoting a retired rate for the rest
of its life. `reasonix-config` reads these through the current-rate and
superseded-rate accessors and restates none of them; a table written twice is
one that drifts.

The vendor-page comparison that checked each rate against the publisher's own
page (`pricecheck`) is not ported to the Rust tree yet. Until it lands as an
xtask command, that check is manual and unguarded: run it before touching a
rate and when a vendor announces a change. A page it cannot read exits non-
zero — unread is its own verdict and never counts as agreement.

## Curated presets

A preset changing shape reaches installs that already have the old one through
the upgrade in `reasonix-config::preset_upgrade`: one declared shape per
generation, and one upgrade that brings a matching entry forward. The guard
is the whole shape — catalog, window, default — because an entry holding what
we shipped is ours to move and anything else its user curated.

Three distinctions are load-bearing. A window the shape did not name is the
user's, so only a shape identified by its window moves one. `vision_models`
**narrows**, so an upgrade marks only the models it adds and only where the
preset says they read images. An explicitly empty list is a choice — nothing
here reads images — which is not the nil that means nobody has said.

## Change discipline

**Assess before editing.** For every change, list callers, consumers of the
same state, sibling features, reload/replay/restart paths, error and edge
states, and frontend equivalents. A fix that breaks a neighbouring behavior is
a failed fix.

**Test the neighbourhood.** Add or extend tests for adjacent functions of the
same component or flow, and run the whole affected suite. Write tests first;
they must fail without the change.

**Fix at the owning layer.** No special-case flags, duplicated paths, or
workarounds at the symptom site. If the design is duplicated or wrong, make
the smallest unifying change: one path instead of two, deleting what becomes
dead. Use current language and framework idioms; do not add a new pattern
where one exists.

**PR evidence.** Every PR description carries: Cause, Blast radius,
Neighbouring behaviours tested, and Why this layer.

**A guard runs on the change class it guards.** A changed-path filter that
excludes the files a pin protects turns that pin into a green that never
happened. `scripts/ci-automation.test.mjs` holds the filters, so a new or moved
pin names the path list that makes it run. Measured twice on this tree: the RFC
7693 vectors were absent from the release job's test step (#486), and the
`scripts` filter excluded `ci.yml`, `deploy-remote.yml`, and `workers/` (#487).

**A verdict needs a positive marker, never an absence.** Evidence is a
`test result:` line, `${PIPESTATUS[0]}`, and `actions/runs/<id>` reporting
`status == completed` with a conclusion. A truncated log tail, an empty
`gh pr checks` body, a job whose `steps` array is empty, and a completion notice
that arrived while the process was still running are not evidence. A leg that
consumes a download pins the declared size and a digest before it verifies
anything (#488).

**Evidence names its range.** Before a zero-finding security review is believed, show
the range contains the commit (`git merge-base --is-ancestor <sha> HEAD`); before a
mechanism is restated from a landed change, show the change (`git show --name-only
<sha>`). An implementer's account of its change describes intent, and a review against
a tree lacking the commit covers nothing: a merged docs PR was reported as adding a
Rust `--bundle-tui` argument, and its commit touched no `.rs` file (#479).

**A test does not earn an artifact.** A committed fixture carries the minimum
derived bytes — a published `.minisign` sidecar and a 64-byte digest, not the
502 KB installer — and never a `.gitignore` negation. A live-asset leg downloads
at run time inside CI, and states what it proves without claiming the artifact
is safe (#483, closed by #484/#486/#488).

## PR hygiene

- **One force-push per round of review feedback.** Multiple force-pushes destroy review history and confuse reviewers.
- **Keep the PR diff minimal.** Only the files relevant to the PR's purpose — no stray changes from other branches.
- **Amend, don't add commits, for review feedback** — keeps the commit history clean.
- **A long lane commits a checkpoint after each step** — build, code, registries, ledger, gates. An agent that dies at its turn limit with uncommitted work loses the lane; one that commits per step leaves a takeover that is a diff rather than a reconstruction.
- **Never restore a worktree file from a scratch snapshot.** A mutation harness's `cp /tmp/<file>.bak` silently discards edits made after the snapshot. Prove a tree clean by byte-comparing against the recorded state *and* by re-checking the invariant the mutation removed.

## Merging

- **Never squash a large branch into one commit.** A big merge is usually many unrelated parts; keep them as separate commits a reviewer can read one at a time.
- **Never rewrite an author.** Every merged commit keeps its original author name and email; credit is not transferable, so do not put your own name on someone else's work.

## Sensitive areas

The paths below decide what the agent is allowed to do — a wrong change here
is not a bug in a feature, it is a hole in a boundary. Declaring them makes
every change under them demand review plus security review before a turn can
finish. Sensitivity is declared, never inferred: the host does not read it out
of how a path is spelled.

- `Core/crates/safety/**` — sandbox, egress, permission, shellsafe, redirectguard.
- `Core/crates/platform/**` — handle, locks, package grant, probe, repair.
- `Core/crates/ext/src/mcp/**` — launcher locks, OAuth state, pinned artifacts.
- `Core/crates/serve/src/**` — gate, device pairing, host routes, password mode.
- `Core/crates/agent/src/approval/**` — approval orchestration.

## Retired rules and dispositions

The rules below left with the Go tree. Each names what it protected and its
disposition; `docs/parity/GO-REMOVAL.md` carries the measured gate table.
None of these properties is silently claimed by a Rust gate that does not
exist.

| Rule | What it protected | Disposition |
| --- | --- | --- |
| `essay`, `banner`, `marker`, `commented-code`, `narrative` | Comment and header prose: no section banners, marked regions, leftover code, or incident narrative. | Retired with the Go source; no Rust counterpart claimed. Comment discipline is review-held until a Rust source rule exists. |
| `file-size`, `function-size`, `complexity` | Per-file line budgets, function length, and complexity ceilings. | Retired with the Go source; no Rust counterpart claimed; the budgets are currently unguarded. |
| `struct-state` | Ratcheted a guarded type on its scalar field count so independent flags could not multiply into unnamed states. | No Rust field-count counterpart. The discipline (group by lifetime into a named sub-state) is review-held. |
| `refusal-path` | Failed a new plain HTTP error in the serve frontend; the typed-code identity had to cross the wire. | Replaced on the Rust side by typed refusal identities in `reasonix-tools`, `reasonix-serve`, and `reasonix-acp`, pinned by Rust-side typed-code tests; the Go-half gate is retired. |
| `error-text` | Failed a new match against an error message. | The convention (classify by typed identity, never text) still stands, but no Rust lint scans for message matching; review-held. |
| `claude-dialect` | Kept prose and prompts out of another assistant's dialect. | Retired with the Go source; unguarded. |
| `orphan` | Flagged declarations no caller referenced. | Retired with the Go source; partly covered by the Rust compiler's unused warnings and clippy `dead_code`, but no declaration-orphan gate exists. |
| `process-input` | Checked process-boundary input handling. | Retired with the Go source; unguarded. |
| `window-state` | Fenced other reads of window state outside its owner. | The window machine now lives in `reasonix-agent::window`; the fence rule has no Rust counterpart gate; review-held. |
| import layering / layer-order | Enforced the Go package import layering. | Replaced by `cargo xtask deps --check` over the crate graph. |
| import ordering | Enforced Go import order within a block. | Retired with the Go source; rustfmt does not enforce an import order; unguarded. |
| `build-artifact` | Blocked commands dropping a binary at the repo root. | Replaced by the cargo convention: all build output lives in `target/`; no gate needed. |
| `temp-dir` | Go test AST analysis of temporary directories. | Retired; Rust tests use `tempfile` and `reasonix-testkit`; no AST gate. |
| `flat-view` | Go AST analysis of flat package views. | Retired; unguarded. |
| `frontend-parity` | `go/types` matrix of controller ports the frontends drive. | Replaced by `cargo xtask ports`: a static route-vs-call set comparison in both directions; the recorded undriven-route and unmounted-port baselines only shrink. |
| coverage gate (`covergate`) | Held sensitive Go packages to their recorded coverage floors. | Replaced by `cargo xtask coverage --check` over `reasonix-safety`, `reasonix-platform`, and `reasonix-ext`, fed by the scheduled `coverage` workflow's LCOV report. |

Retired gates: `gofmt`, `go vet`, `golangci-lint`, `go test -race`, the
Windows and race shards, the `sdk (os)` matrix, `govulncheck`, the Makefile
Go targets, and `prod_fast_test` leave with the Go tree. The advisory class
`govulncheck` held is replaced by `cargo deny check advisories`; the rest have
no Rust equivalent in the kernel gates listed above.
