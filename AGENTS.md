# Reasonix project memory

This file loads into every session's system prompt, so it has to be read whole:
reference prose lives in `docs/**` and returns here as one pointer line. A rule
stated here must be checkable — it names the crate, gate, or test that holds it.
It is byte-budgeted, and it is not the only file that loads (§Memory), so a root
`REASONIX.md` must not be reintroduced beside it.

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

- `cargo xtask parity --check` validates `docs/parity/LEDGER.md`, whose row rules are §Parity ledger below; the ledger is the source of truth for rewrite progress.
- `cargo xtask deps --check` walks every member manifest against the crate direction graph frozen in the `## Decision` section of `docs/adr/0001-crate-layout.md`, failing closed on an unregistered package or a disallowed edge, including the forbidden reach `reasonix-studio-host -> reasonix-cli`.
- `cargo xtask lint` is the standards ratchet over `xtask/lint-baseline.json`: recorded debt is tolerated, new debt fails. Never hand-edit that baseline to go green; raising a recorded budget needs `--allow-widen` with a justification in the PR.
- `cargo xtask ports` compares the controller routes mounted in `Core/crates/serve/src` against the ports the `GUI/desktop-tauri/src/port` shell drives, both directions; its `xtask/port-parity-baseline.json` array only shrinks.
- `cargo xtask release` checks that each frontend release line's version identities agree — the `studio` line and the `tui` line, which version independently and are never compared across.
- `cargo xtask coverage --check` holds `reasonix-safety`, `reasonix-platform`, and `reasonix-ext` to the line-coverage floors in `xtask/coverage-baseline.json`.
- `cargo deny check` applies the dependency, license, advisory, and registry policy from `deny.toml`; the scan runs in the CI `lint` job.

The mechanics sit in `CONTRIBUTING.md` §Quality gates and §Lint rules: the narrowing flags, the release-line manifests, the coverage workflow, and every rule name the gate enforces.

A green gate and a merge verdict are different readings of the same run, and both are read wrong: `mergeable_state`, which endpoint reports which contexts, and how the required set is changed are recorded in `docs/CI_MERGEABILITY_RUNBOOK.md`.

### Build buckets and disk

Every local build points `CARGO_TARGET_DIR` at a bucket under `%TEMP%`, never at a
`target/` directory inside a worktree. The frontend toolchain gets no bucket at all.
`[profile.dev]` and `[profile.test]` set `debug = 0` in the root manifest to hold a bucket
under 25 GB — when a panic stack needs line numbers, pass `-Cdebuginfo=1` through
`RUSTFLAGS` for that run rather than re-enabling debug info for everyone.

Naming, the three-bucket ceiling, `CARGO_INCREMENTAL=0`, the per-wave numbers, and the
free-space floor are `CONTRIBUTING.md` §Build buckets and disk.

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
- `.github/workflows/**` — CI gates, required contexts, release legs.

## Workspace layout

The kernel is a Cargo workspace under `Core/crates/`, automation is `xtask/`, and
the Tauri shell plus its Vue SPA are their own npm and Cargo root;
`CONTRIBUTING.md` §Project structure carries the tour.

Product roots are uppercase: `Core/`, `GUI/`, `TUI/` (`docs/adr/0005`), and
`TUI/` holds the terminal's staged identity and no binary (`docs/adr/0010`).
Dated records — `docs/adr/**`, `docs/parity/**`, `release-notes/**` — keep the
casing they were written with; do not capitalize history. The enforcer is
`scripts/tree-case-gate.test.mjs`, which checks opened paths and skips `.md`.

The roles below say where a change belongs; each crate's owned surface is
`CONTRIBUTING.md` §Project structure, and `cargo xtask deps --check` judges these
names against the graph §Gates names.

| Crate | Owns |
| --- | --- |
| `reasonix-core` | Primitives with no domain meaning; reaches no domain crate. |
| `reasonix-contract` | The frozen compatibility surface — the one place a wire field may be declared. |
| `reasonix-platform` | OS-facing primitives; the only crate that may know the OS. |
| `reasonix-config` | Configuration, and the path roots every other crate resolves through. |
| `reasonix-safety` | The permission and sandbox seam. |
| `reasonix-state` | Persistent session state. |
| `reasonix-provider` | The transport to an OpenAI-compatible endpoint; rustls only. |
| `reasonix-tools` | The tool ABI and the built-in tools. |
| `reasonix-ext` | Everything a user installs rather than codes. |
| `reasonix-remote` | The SSH transport: dial, authentication, jump chain, host-key trust; the host book stays in `reasonix-config`. |
| `reasonix-agent` | The turn loop. |
| `reasonix-session` | The controller write side and hub read side. |
| `reasonix-tui` | Terminal frontend. |
| `reasonix-serve` | HTTP/SSE loopback frontend. |
| `reasonix-acp` | ACP protocol surface. |
| `reasonix-cli` | CLI entry; dispatches to the sibling frontends. |
| `reasonix-assembly` | The composition root every frontend is wired through. |
| `reasonix-testkit` | Test-only helpers; dev- or build-dependency only, exempt from direction rules. |
| `Core/apps/reasonix` | The `reasonix` binary. |
| `GUI/apps/reasonix-studio-host` | Studio loopback host binary; must not reach `reasonix-cli` over any path. |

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
host-protected, and an incomplete observation never establishes scope.

The set definitions, today's per-platform observation bounds, the three sandbox
protection dimensions, the sandbox seam's fail-closed rule (`reasonix-safety::sandbox::Spec`
with no OS backend wired is refused, never silently unconfined), and the two
open gaps — `.git` reads during a build, and a Windows symlink out of the
workspace — are `docs/SPEC.md` §3.18. Closing a gap means widening observation
or narrowing writability, never widening what a check is taken to prove.

### Parity ledger

`docs/parity/LEDGER.md` carries one row per acceptance-testable behavior.
Statuses are `todo`, `wip`, `done`, `blocked`, `deferred`,
`intentional-break`, as `xtask/src/ledger.rs` declares them.

The gate judges Evidence shape: a `done` or `blocked` row's must be neither
empty nor a `pending`/`-`/`—` sentinel, an `intentional-break` row's must
contain `docs/adr/`. Whether a row names a real test, a reason, or a live ADR
is review-held.

The `deferred` arm reads content: a whole-word `target` marker whose phrase
carries one unambiguous full `MAJOR.MINOR.PATCH`, strictly later than the cut
read from `Cargo.toml [workspace.package] version`, pre-release identifiers
numeric and build metadata ignored; a phrase naming none or two is refused,
not guessed. The ledger, not this file, is the record of what the Rust kernel
actually does.

### Context projection

Canonical dynamic state — the skill registry, the memory store — lives in its
owner; the model sees a projection of it onto each request. Only declared prefix
configuration moves the cache-stable prefix. A changed canonical state makes the
next eligible turn carry the new projection or say why it is not owed. Same
canonical and projection state means byte-identical model-visible bytes. The
five properties and the settlement rule are
`docs/SESSION_MEMORY_RETRIEVAL.md` §Context projection.

## Standing rules

- Shared seam, not a frontend. Add behavior to the kernel the frontends inherit; the Studio host reaches the kernel only through `reasonix-assembly`.
- Judgements read structure, never wording: shell ASTs (`reasonix-core::shellparse`), types, contracts, tool schemas. Phrase tables and message sniffing have been retired in batches because each misfires on real input, and a misfiring judgement inside a gate is worse than no gate. Security allow-lists are the exception and stay. Something that can only be built by matching words does not get built — say what is missing instead of guessing.
- Error identity: what a caller must tell apart carries an identity — a typed code or an enum variant — never a sentence. Only the producer knows whether a deadline expired rather than a socket closed, and a message is where that knowledge goes to die. Classification by `to_string().contains(...)` is banned. Refusal and error identities live in `reasonix-tools::refusal`, `reasonix-serve::refuse`, `reasonix-provider::error`, and `reasonix-acp::errors`.
- Whoever first knows why an operation failed owns its class. A transport status is not a domain identity, and a display string is not a classification; past that boundary a layer may project the class, never re-derive it. Domain, internal, and dependency are three answers with three different things to do next.
- Failure attribution is host-owned state. When the host can determine why an operation failed or stopped — truncation, timeout, unavailable context, dependency skipping, policy refusal, output spill, argument parsing — that cause goes to the model. Surfacing only the downstream symptom leaves it to invent one, and the invented rule outlives the incident.
- A host-owned identity has to cross the model-visible boundary. Stable step ids, typed error codes, boundary causes — anything the host expects the model to cite — must appear wherever that state is rendered for it. Canonical dynamic state stays out of the cache-stable prefix; project the identities needed to act on it at the turn tail.
- A metric is its definition, not its name. Before a number becomes a finding, state what it counts, from which anchor, over which population, and what it excludes. A number without those four lines is an observation, not a result.
- A constructed state is not a reachable one. Before a destructive test or counterfactual is reported as a defect, say who in production produces that state, through which transitions, across which persistence boundary, under whose authority, and whether a real run has reached it. Severity is reachability times frequency times authority, not "can be bypassed".
- Performance features land with an effect test at their final boundary: assert what actually reaches the provider request, frontend sink, or trajectory through the real assembly. Component correctness is not system effectiveness.
- Delegation: the seam is `reasonix-tools::builtin::delegate`, and everything a worker may do is bound behind seams `reasonix-assembly` owns. The file-level inventory and the not-yet-pinned profile/grant/context/scheduler separation are `docs/AGENT_BRIEF.md` §1.
- A brief states what must hold and which bytes are the oracle, never a primitive's internals. Say what must be true and name the fixture that decides it; `docs/AGENT_BRIEF.md` §2 is the author-side form and the byte-level definitions live where they are implemented, e.g. `docs/UPDATE.md`.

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

The size, complexity, and commented-code budgets are live `cargo xtask lint` rules
(`CONTRIBUTING.md` §Lint rules). The Go linter rules with no Rust counterpart, and
the disciplines that stay review-held, are recorded in
`docs/parity/GO-REMOVAL.md` §What the retired rules leave behind.

## Memory

- Standing instructions are hierarchical and every distinct supported file loads, so `AGENTS.md` is not merely a fallback: committed/shared `REASONIX.md`, `AGENTS.md`, `CLAUDE.md` in that order (`Core/crates/state/src/instruction/resolver.rs:11`); personal `*.local.md` variants; matching files in ancestor directories; and user-global files under the memory state root (`REASONIX_STATE_HOME`, otherwise `REASONIX_HOME`, otherwise the platform default).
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
