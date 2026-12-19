# Reasonix project memory

This file loads into every session's system prompt, so it has to be read whole:
reference prose lives in `docs/**` and returns here as one pointer line. A rule
stated here must be checkable — it names the crate, gate, or test that holds it.

The loader reads `REASONIX.md`, `AGENTS.md`, `CLAUDE.md` in that order and loads
each that exists (`Core/crates/state/src/instruction/resolver.rs:11`), so a root
`REASONIX.md` must not be reintroduced beside this file.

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
- `cargo xtask deps --check` enforces the crate direction graph frozen in the `## Decision` section of `docs/adr/0001-crate-layout.md`, including the forbidden reach `reasonix-studio-host -> reasonix-cli`.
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
- `instruction-budget`: the root instruction file stays under its recorded byte budget, and `## Gates` and `## Sensitive areas` start above the byte the harness truncates at — a silently dropped tail is a false control.

A green gate and a merge verdict are different readings of the same run, and both are read wrong: `mergeable_state`, which endpoint reports which contexts, and how the required set is changed are recorded in `docs/CI_MERGEABILITY_RUNBOOK.md`.

### Build buckets and disk

Every local build points `CARGO_TARGET_DIR` at a bucket under `%TEMP%`:
`rt-shared` is the main bucket, and `rt-shared-b` / `rt-shared-c` exist only
while two or more Rust-heavy lanes compile at the same time. Three buckets is
the ceiling; a fourth means the lanes serialize instead. No `target/` directory
ever lives inside a worktree, and the frontend toolchain (pnpm, vite, vitest)
gets no bucket at all.

A bucket stays at or under 25 GB. `[profile.dev]` and `[profile.test]` set
`debug = 0` in the root manifest for this reason; when a panic stack needs line
numbers for one run, pass `-Cdebuginfo=1` through `RUSTFLAGS` for that run
rather than re-enabling debug info for everyone.

The measurement procedure — sizing a run, the three numbers recorded per wave,
and the free-space floor — is `CONTRIBUTING.md` §Build buckets and disk.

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

## Workspace layout

The kernel is a Cargo workspace under `Core/crates/`; the shippable binaries live
in `apps/`, automation in `xtask/`, the Tauri shell and its Vue SPA in
`GUI/desktop-tauri/` (their own npm and Cargo root, excluded from the kernel
`Cargo.lock`), and helper scripts in `scripts/`. `CONTRIBUTING.md` carries the
directory tour.

Product roots are uppercase: `Core/`, `GUI/`, `TUI/` (`docs/adr/0005`). Dated
records — `docs/adr/**`, `docs/parity/**`, `release-notes/**` — keep the casing
they were written with; do not capitalize history. The enforcer is
`scripts/tree-case-gate.test.mjs`, which checks opened paths and skips `.md`.

The crate graph and the reason for every edge are frozen in the `## Decision`
section of `docs/adr/0001-crate-layout.md`; do not restate it here. The roles
below are what the table is for, and `cargo xtask deps --check` walks every
member manifest against that graph, failing closed on an unregistered package or
a disallowed edge.

| Crate | Owns |
| --- | --- |
| `reasonix-core` | Encoding, file lock/path/util, envvars, i18n, secrets, shell AST, VCS. No domain crate. |
| `reasonix-contract` | Frozen wire and data contracts: event envelopes, provider and tool surfaces, error codes, pricing. The compatibility surface. |
| `reasonix-platform` | OS primitives: process and signal, logs, crash report, handles, locks, path cleaning, probe, repair. |
| `reasonix-config` | TOML schema, defaults, layering, the path roots every crate resolves through. |
| `reasonix-safety` | Path validation, shell AST rules, redaction, egress and redirect guards, permission decisions, the sandbox seam. |
| `reasonix-state` | Persistent session state: session store, SQLite, checkpoints, memory, inbox, history and usage catalogs. |
| `reasonix-provider` | OpenAI-compatible client: request encoding, SSE decode, usage normalization, typed error classification. rustls only. |
| `reasonix-tools` | Tool ABI: `Tool` and capability traits, per-run registry, typed refusal identities, built-in tools. |
| `reasonix-ext` | MCP clients, plugins, skills, hooks, themes, Extension Protocol v2. |
| `reasonix-agent` | Agent loop: turn spine, approvals, seams, composition, window projection and fold, cancellation, sink, stream. |
| `reasonix-session` | Hub read side and controller write side: workspace list and tree, session listings, turn control and steering, adjudication, memory. |
| `reasonix-tui` | Terminal frontend. |
| `reasonix-serve` | HTTP/SSE loopback frontend: gate, refusal envelope, broadcaster, SSE transport, hub routes. |
| `reasonix-acp` | ACP surface: frame codecs, JSON-RPC, capabilities, wire DTOs, lifecycle, dispatch. |
| `reasonix-cli` | Subcommand routing, flags, exit codes; dispatches to the sibling frontends. |
| `reasonix-assembly` | Composition root: wires config, providers, tools, sessions, frontends into the binaries. |
| `reasonix-testkit` | Test-only helpers; dev- or build-dependency only, exempt from direction rules. |
| `Core/apps/reasonix` | The `reasonix` binary. |
| `GUI/apps/reasonix-studio-host` | Studio loopback host binary; must not reach the CLI crate over any path. |

## Architecture guarantees

### Cache-first ordering

The request composer (`reasonix-agent::compose`) builds one cache-stable prefix
— system prompt and tool schemas — then the transcript's provider projection.
Retries replay the exact request the seam returned; DeepSeek's prefix cache keys
on these bytes, so wall-clock metadata never crosses the transport. Never mutate
the prefix mid-session: ordinary memory and skill writes ride the turn tail.
Pinned memory bodies are the declared exception — pinning is a request to pay
one cold start.

### Event wire

Kernel events speak the shared frontend JSON contract in
`reasonix-contract::eventwire`; `eventwire_manifest.json` is the field-set
authority both parity gates read. Pairs are declared in the wire-parity table,
never inferred: spelling alone does not make a mirrored contract from a struct
that merely carries JSON tags.

### Trust domain

Three sets stay apart, because conflating them turns a performance number into a
security claim. The invariant is
`Writable ∩ VerificationRelevant ⊆ Observable ∪ HostProtected`: state an action
can both modify and use to back a delivery claim must be host-observable or
host-protected, and an incomplete observation never establishes scope. The set
definitions, today's per-platform observation bounds, and the three sandbox
protection dimensions are `docs/SPEC.md` §3.18.

The sandbox seam (`reasonix-safety::sandbox::Spec`) carries write roots, network,
egress route, session temp, and the OS backend. A spec asking for enforcement
with no backend wired stays refused by the caller — fail-closed, never a silent
unconfined run.

Two gaps are open, not decided: a build reading `.git` makes VCS state
VerificationRelevant while the walk skips it; on Windows a symlink out of the
workspace is neither observed nor protected. Closing either means widening
observation or narrowing writability — never widening what a check proves.

### Parity ledger

`docs/parity/LEDGER.md` carries one row per acceptance-testable behavior.
Statuses are `todo`, `wip`, `done`, `blocked`, `intentional-break`. A `done`
row needs evidence (a test name or a reproducing command); `blocked` needs a
reason; an `intentional-break` row links an ADR. The ledger, not this file, is
the record of what the Rust kernel actually does.

### Context projection

Canonical dynamic state — the skill registry, the memory store — lives in its
owner; the model sees a projection of it onto each request. Only declared prefix
configuration moves the cache-stable prefix. A changed canonical state makes the
next eligible turn carry the new projection or say why it is not owed. Same
canonical and projection state means byte-identical model-visible bytes. The
five properties and the settlement rule are
`docs/SESSION_MEMORY_RETRIEVAL.md` §Context projection.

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
pin names the path list that makes it run.

**A verdict needs a positive marker, never an absence.** Evidence is a
`test result:` line, `${PIPESTATUS[0]}`, and `actions/runs/<id>` reporting
`status == completed` with a conclusion. A leg that consumes a download pins
the declared size and a digest before it verifies anything.

**Evidence names its range.** Before a zero-finding security review is believed,
show the range contains the commit (`git merge-base --is-ancestor <sha> HEAD`);
before a mechanism is restated from a landed change, show the change
(`git show --name-only <sha>`). An implementer's account describes intent.

**A test does not earn an artifact.** A committed fixture carries the minimum
derived bytes and never a `.gitignore` negation; a live-asset leg downloads at
run time inside CI and states what it proves without claiming the artifact is
safe.

The measurements behind those four rules — which pin was absent from which job,
which filter excluded its own paths, which report named a commit that touched no
such file — are `docs/CI_MERGEABILITY_RUNBOOK.md` §7.

## Comments

Default is none — the code is the truth. Write one only when the **why** is
non-obvious: a hidden constraint, a workaround anchored to something verifiable,
an invariant the type system cannot express, or an external-protocol quirk.

A comment states the constraint that holds now. It does not narrate how the code
got here: a reader who has never seen an earlier version must lose nothing, and
past tense about this code's own behavior is the tell. An external protocol's
history is not. The incident behind a rule belongs in the commit message.

- **English, always** — every comment, in every other language the tree is written in.
- Every other comment: ≤3 lines. Struct-field and trailing `//`: 1 line.
- Never: restatements of the code, phase/stage narrative, incident or conversation history, section banners, commented-out code, `@param` lists.
- `TODO(#nnn):` and `HACK(#nnn):` need the issue anchor. `FIXME` is banned.
- **Stylesheets carry none.** A rule's selector and its declarations are the whole statement. What a CSS comment would have said goes to the component it constrains, or to the stylesheet's companion document.

`file-size`, `function-size`, `complexity` and `commented-code` are live
`cargo xtask lint` rules. The Go linter rules with no Rust counterpart, and the
disciplines that stay review-held, are recorded in
`docs/parity/GO-REMOVAL.md` §What the retired rules leave behind.

## Memory

- Standing instructions are hierarchical: committed/shared `REASONIX.md`, `AGENTS.md`, `CLAUDE.md`; personal `*.local.md` variants; matching files in ancestor directories; and user-global files under the memory state root (`REASONIX_STATE_HOME`, otherwise `REASONIX_HOME`, otherwise the platform default). All distinct supported files in a directory load; `AGENTS.md` is not merely a fallback.
- `@path` on its own line imports another file's contents, confined to the import roots; cycles and symlink escapes are rejected.
- `#<note>` in chat quick-adds an always-on instruction. The `remember` tool instead saves a fallible background fact (frontmatter file + `MEMORY.md` index). Fact `type` classifies content; independent `scope` controls whether it is project-only (the default) or explicitly global.
- The saved-fact index stays out of the stable prefix and is reached through the `memory` tool; pinned bodies and global user/feedback bodies load into it, the latter as lower-priority compatibility guidance. The current turn receives a tail note.

## Config and pricing

Vendor rates: official list prices live only in `reasonix-contract::pricing::rates`,
oldest generation first. A price change is an **append, never an edit**, and
`reasonix-config` reads it through `current_rate` and `superseded_rates`,
restating no figure. Until `pricecheck` lands as an xtask command the
vendor-page comparison is manual and unguarded. See `docs/BILLING.md` §The rate
book.

Curated presets: one declared shape per generation, and one upgrade in
`reasonix-config::preset_upgrade` that brings a matching entry forward. An
explicitly empty `vision_models` is a choice, not the nil that means nobody has
said. See `docs/CONFIG_PATHS.md` §Curated presets.

## Notes

One tool call costs one model round trip, so calls that do not depend on each
other belong in the same round: several reads, edits to different files, a check
after the edit that enables it.

## PR hygiene

- **One force-push per round of review feedback.** Multiple force-pushes destroy review history and confuse reviewers.
- **Keep the PR diff minimal.** Only the files relevant to the PR's purpose — no stray changes from other branches.
- **Amend, don't add commits, for review feedback** — keeps the commit history clean.
- **A long lane commits a checkpoint after each step** — build, code, registries, ledger, gates. An agent that dies at its turn limit with uncommitted work loses the lane; one that commits per step leaves a takeover that is a diff rather than a reconstruction.
- **A brief carries boundaries, the cadence above, and acceptance commands with their markers** — the checklist and the failures behind it are `docs/AGENT_BRIEF.md`.
- **A dead lane is taken over in this order.** Read `git status --porcelain` before deciding what survived, keep the partial work, `git rebase --onto origin/main <old-base> <branch>` when the base moved, then land a checkpoint commit. Never open a takeover with `switch`, `checkout --`, or `clean`.
- **Scratch goes under `Desktop/Projects/tmp/`, never `/tmp`.** `/tmp` is cleaned by the OS, and it has held the only copy of a snapshot a later step needed.
- **Never restore a worktree file from a scratch snapshot.** A mutation harness's `cp /tmp/<file>.bak` silently discards edits made after the snapshot. Prove a tree clean by byte-comparing against the recorded state *and* by re-checking the invariant the mutation removed.

## Merging

- **Never squash a large branch into one commit.** A big merge is usually many unrelated parts; keep them as separate commits a reviewer can read one at a time.
- **Never rewrite an author.** Every merged commit keeps its original author name and email; credit is not transferable, so do not put your own name on someone else's work.
- **Merged state is proved from the platform, not from history.** This repository squash-merges, so `git merge-base --is-ancestor origin/<lane> origin/main` reads false for a lane that landed. Prove it from `gh pr view <n> --json state,mergedAt,mergeCommit`; never conclude "branch not merged" from ancestry.
