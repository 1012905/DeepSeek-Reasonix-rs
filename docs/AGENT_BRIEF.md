---
owner: @SivanCola
backup: @esengine
status: active
reviewed: 2026-12-20
---

# Agent brief discipline

How a sub-agent lane is briefed, and how its report is read, on a repository whose implementation
work is done by lanes. Every rule names the gate, command, or fixture that decides it and the
committed rule in `AGENTS.md` it expands. This is reference material for a run going wrong, not a
gate.

## 1. Purpose

The kernel's delegation seam is the implementation's, not this file's, but the root instruction file
carries one line about it, so the inventory it omits lives here:

| Delegation member | Where it is owned |
| --- | --- |
| Spawn card, argument contract, validation, result shape, pagination | `reasonix-tools::builtin::delegate` |
| The real child loop, the transcript store, the parent-session lineage check | Behind the seams `reasonix-assembly` binds |
| Profile / grant / context / scheduler separation | Not yet pinned by a Rust boundary test — an open gap, not a settled design |

This file covers the other side — the brief a person writes, and the evidence a supervisor demands
before repeating what a lane said.

Two failure classes cost real time in December 2026: a lane that died at its turn cap leaving
uncommitted work (§3), and a lane whose account of its own change or numbers was false (§4). Both
now carry a committed rule in `AGENTS.md`, so this file keeps only what the instruction file does
not: the checklist form, the measured failure, and the reading commands. A rule with no committed
home is stated here and marked as such — §4.3 and §5.

Rules are cited by `AGENTS.md` section, never by line: the instruction file is byte-budgeted and is
compressed on a regular basis, and a line anchor is wrong after the next trim.

| Section | Subject | Held by |
| --- | --- | --- |
| §2 | What a brief carries | `AGENTS.md` §Standing rules, `docs/TASK_CONTRACT.md:16-18`, `docs/SPEC.md:762-770` |
| §3 | Lane state: checkpoints, takeover, scratch | `AGENTS.md` §Gates and §PR hygiene, `git status --porcelain`, `gh pr view` |
| §4 | Reading a report | `AGENTS.md` §Change discipline, `docs/CI_MERGEABILITY_RUNBOOK.md` §7, `git show --name-only` |
| §5 | Unattended execution | `AGENTS.md` §Sensitive areas, `docs/TASK_CONTRACT.md:42-44`; stated here, no gate holds them |
| §6 | Reuse, findings, scope | `AGENTS.md` §Gates and §PR hygiene |

## 2. What a brief carries

### 2.1 One brief, three things

A brief states the task, the budget, and the acceptance criteria. Nothing else is owed by the author.

- **Task** — what must be true when the lane lands, and the boundary it may not cross: the files it
  owns, the paths it must not touch, the shared registries a change has to update.
- **Budget** — cost, thinking effort, and the turn cap the lane must checkpoint against (§3.1).
  `max_turns` is a per-call value carried by the task or the scheduler, never a profile field:
  `docs/SPEC.md:762-770`.
- **Acceptance criteria** — the commands that decide the work, written so a different person can run
  them without the author's context. Exit codes, not narration.

Steps are the lane's to plan. `docs/TASK_CONTRACT.md:16-18` says it for user-facing prompts:
"Strong coding agents usually do not need step-by-step thinking instructions. They need clear
boundaries and acceptance criteria." Enumerating micro-steps trades the lane's judgement for the
author's guess about the file layout, and a lane told which module owns a behavior stops reading it.

### 2.2 No role, no emphasis

Strip "you are an expert …", "务必", "important", "double-check", "make sure", "dispatch a
specialist". They raise cost and not quality, and no reviewer can check one. What replaces them is
the named gate, the oracle bytes, and the acceptance command: `cargo xtask lint` for a standard, the
committed fixture for a digest, one `cargo test` filter for a behavior.

`AGENTS.md` §Standing rules is the same rule applied to judgements — read structure, never wording. A brief
written in emphasis words is a judgement written in wording, and it misfires the same way, on real
input, inside a lane that has no way to argue with it.

### 2.3 What must be true, not how it works

`AGENTS.md` §Standing rules is the committed rule. Its author-side form: a brief MAY name a constraint and the
fixture deciding it, and MUST NOT assert a primitive's internals as fact.

Measured: a brief said the minisign HashEdDSA prehash was `SHA512(PK)`; the lane disproved it against
published bytes — it is the unkeyed BLAKE2b-512 of the artifact (`Core/crates/core/src/blake2b.rs:1`,
consumed at `Core/crates/serve/src/updater/verify.rs:149`). "The sidecar's `sc` equals the published
digest file" reaches the same code with no false premise; the definition is `docs/UPDATE.md`.

## 3. Lane state

### 3.1 Checkpoint after every step

`AGENTS.md` §PR hygiene fixes the order and the reason — a background lane has a hard turn cap, and five
lanes here reached it with uncommitted work. What each step's commit holds:

1. **build** — the tree compiles and the new tests exist;
2. **code** — the change itself, with its tests;
3. **registries** — the route, port, and wire tables the change moves, never a gate baseline on the side
   (a lint budget rises only through `--allow-widen`, the port-parity array only shrinks: `AGENTS.md` §Gates);
4. **ledger** — the `docs/parity/LEDGER.md` row, with the evidence a `done` row requires;
5. **gates** — the list at `AGENTS.md` §Gates, each reported with its exit code.

Proof of a lane's state is read by whoever supervises, never assumed from the lane's own sentence:

```bash
git status --porcelain                              # empty means a checkpoint exists
gh pr view <n> --json state,headRefOid,mergeCommit  # what actually landed
```

### 3.2 Takeover order is fixed

`AGENTS.md` §PR hygiene holds the order: read `git status --porcelain` before deciding what survived, keep the
partial work, rebase when the base moved, land a checkpoint commit — on the lane's own branch,
describing the lane's work, so a takeover is a diff rather than a reconstruction.

What the one-line rule cannot carry is why the shortcut is fatal: opening a takeover with `switch`,
`checkout --`, or `clean` in a dirty tree turns an interrupted lane into a lost one. Relocation into a
worktree comes after the checkpoint — buckets at `AGENTS.md` §Build buckets and disk, measurement at `CONTRIBUTING.md` §Build buckets and disk.

Whether a lane landed is a platform reading, never a history reading: this repository squash-merges,
so a `merge-base` ancestry test reads false for a lane that merged. `AGENTS.md` §Merging states it;
`docs/CI_MERGEABILITY_RUNBOOK.md:147-151` records the near-miss that produced it.

### 3.3 Scratch is not a source

`AGENTS.md` §PR hygiene fix the location and the prohibition: scratch under `Desktop/Projects/tmp/`, never
`/tmp`, and no worktree file restored from a snapshot. It fails silently: the `cp` discards every later
edit, the tree reads clean, the work is gone. `stray-file` (`CONTRIBUTING.md` §Lint rules) is the same discipline at
the tree boundary — a scratch copy left inside the worktree is gate debt.

## 4. Reading what a lane reports

### 4.1 Implementation and certification are different agents

A lane's account of what its own change does is a claim, the same class as a number it reports. Read
the landed diff before restating it:

```bash
git show --name-only <sha>
git grep -n "<symbol the report named>"
```

Measured: a merged documentation PR was reported to add a Rust command-line flag, and its commit
touched no `.rs` file while the named symbol existed nowhere in the tree
(`docs/CI_MERGEABILITY_RUNBOOK.md:144`). The reporting agent cannot run those commands against
itself, because it is the source of the claim.

### 4.2 A verdict needs a positive marker

`AGENTS.md` §Change discipline states the rule and `docs/CI_MERGEABILITY_RUNBOOK.md` §7 records the absences on
this repository that were each read as a pass: a truncated log tail, an empty `gh pr checks` body, a
job with no steps, a completion notice that arrived early. Its sharpest form is the vendor-rate
check — a page the comparison cannot read "exits non-zero; unread is its own verdict and never counts
as agreement" (`docs/BILLING.md:77-78`).

For a brief this is a writing instruction: every acceptance criterion names the marker that proves the
run happened — a gate reads its own exit code or `${PIPESTATUS[0]}`, never a pipe's tail, and a
wait-for-CI loop needs a plausible row count before a zero says anything.

### 4.3 Two failures of the same kind stop the lane

No committed file holds this rule, so this file states it. On the second failure of one class the
lane stops patching, re-examines the assumption a third attempt would rest on, and reports the
assumption that was wrong rather than another patch. `AGENTS.md` §Standing rules makes a cause host-owned
state that reaches the model; §4.1 makes the same cause the deliverable a supervisor reads.

## 5. Unattended execution

When a brief says the work continues without its author, it MUST also say what the lane may decide
alone. Four rules, each from a lane that stalled or overreached.

- **Never stall on a missing input.** Make the most conservative decision consistent with the existing
  code, docs, and tests, name it in the report as an assumption, and finish the rest. A brief whose
  two readings the tree cannot separate is a brief the author rewrites.
- **Record the unreachable as unverified, with the reason.** A leg needing network, a credential, or an
  environment the lane cannot run is reported `unverified: <reason>` and the rest is completed.
  Silence reads as pass, which is §4.2's failure.
- **Never fabricate.** Command output, test results, screenshots, links, and file contents come from
  running something. An invented result is a defect in the report, not in the tree.
- **Unattended is not licence for a destructive or shared-state action.** No force-push without
  `--force-with-lease`, no branch or worktree deletion, no write to remote state such as branch
  protection or a merge. A permission boundary that refuses is reported, not worked around.

A sub-agent brief MUST NOT instruct a lane to delete a worktree or a branch "to clean up": the
supervisor decides that, and the deletion is unrecoverable exactly when the lane was wrong about its
own state (§3.1).

Paths listed as sensitive in `AGENTS.md` §Sensitive areas keep their review requirement unattended; a lane does
not relax them because nobody is watching. The product's own pause policy
(`docs/TASK_CONTRACT.md:42-44`) draws the same line for a running agent: keep working unless the next
step is irreversible, externally visible, a scope change, or needs information only the user has.

## 6. Reuse, findings, and scope

### 6.1 Reuse before new

Before a new helper, module, or dependency, the report states what was checked — the existing crate
surface and its direction graph (`cargo xtask deps --check`, `AGENTS.md` §Gates), the standard library,
and what `Cargo.lock` already carries — and why none of it covers the need.

`Core/crates/core/src/blake2b.rs:3-5` is the shape of that sentence: the digest is written in-tree
because `ring`'s public digest API is SHA-1 and SHA-2 only, and "a dependency added for one hash
function is supply chain `cargo deny` would have to keep auditing". A new dependency also goes
through `deny.toml` and `cargo deny check` (`AGENTS.md` §Gates). Versions are raised, never downgraded to
keep code unchanged: a downgrade re-opens an advisory `cargo deny` already closed.

### 6.2 A finding is judged against the tree

A reviewer's finding — human, model, or an L3 security review — is answered against the tree, not
against its confidence. Three responses, in preference order: a citation or a test that shows the
defect; a refutation naming the guard that already covers it; or the useful half converted into a
regression pin.

Measured: a "missing CSRF protection" on a serve route. The guard is method-wide middleware —
`csrf_guard_middleware` at `Core/crates/serve/src/auth.rs:749`, layered onto the whole router at
`Core/crates/serve/src/router.rs:388` — so no route carries its own gate, and the finding describes
the design rather than a hole. The other recurring shape is a finding about another worktree's
in-flight edit rather than this lane's diff, which is why §4.1 reads the landed commit first.

### 6.3 Scope grows by decision

A lane that finds a neighbouring defect reports it and stops. It does not fold an unrelated fix into
the diff: "Keep the PR diff minimal" and one force-push per review round are standing rules
(`AGENTS.md` §PR hygiene), and a mid-review scope change makes the second one a story about destroyed
history. Widening is the supervisor's call because it changes which lanes can still land: the shared
files — `docs/parity/LEDGER.md`, the gate baselines, the instruction family — serialize across lanes.

## 7. Checklist a brief must answer

Each line is a question the acceptance criteria can be checked against, mirroring the PR evidence
sections at `AGENTS.md` §Change discipline.

| Question | What proves the answer |
| --- | --- |
| Cause — what breaks today, and which command or fixture shows it? | A reproducing command with its exit code, or a named failing test. |
| Blast radius — which callers, frontends, ledger rows, and baselines does this touch? | The list, plus the gate that walks it: `cargo xtask deps --check`, `cargo xtask ports`, `cargo xtask parity --check`. |
| Neighbouring behaviours tested — which suites ran, and with which exit codes? | Per-suite exit codes, not a summary sentence; failures named by test id. |
| Why this layer — which owner crate holds the change, and what was reused? | The owner per the ADR-0001 graph, and the reuse search from §6.1. |
| Checkpoint — is each step committed before the next begins? | `git status --porcelain` empty at each handoff (§3.1). |
| Assumptions and unverified — what was decided alone, and what could not run? | Each assumption named as one, each unreachable leg marked `unverified: <reason>` (§5). |
