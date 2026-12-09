---
owner: @SivanCola
backup: @esengine
status: active
reviewed: 2026-12-05
---

# Audit: upstream v1.x/v2 claims against Studio 0.9.0

- Date: 2026-12-05.
- Baseline: tag `studio-v0.9.0`, commit `9469cf0b4` (the last commit that carried the Go kernel).
- Re-checked at: `origin/studio` `5e668d59c`, 2026-12-05, read-only.
- Scope: `gui/desktop-tauri`, `gui/apps/reasonix-studio-host`, `core/crates/*`.
- Out of scope: the retired Go kernel (deleted in `179a0855b`); upstream tracker data.

## Why this document exists

A widely shared article listed ten groups of defects in DeepSeek-Reasonix v1.x/v2, citing
upstream issue numbers `#3xxx`–`#8xxx`. Those numbers belong to `esengine/DeepSeek-Reasonix`,
not to this repository, and the product has since been rewritten in Rust.

This audit verifies the **behaviour** behind each claim against the shipped 0.9.0 code path.
It records where a claim no longer applies, where it was genuinely fixed, and where it is
still reproducible.

Every verdict carries a `file:line` anchor or a test name. The status vocabulary keeps the
distinction between *fixed* and *not ported yet*.

## Status vocabulary

| Status | Meaning |
|---|---|
| **FIXED** | Implemented on the shipped path and asserted by a test. |
| **PARTIAL** | Some paths fixed; the remaining ones are named. |
| **STILL PRESENT** | Reproduces at the baseline on the shipped path. |
| **NOT PORTED** | The surface is absent, so the claim cannot reproduce. **Not a fix.** |
| **ARCHITECTURE DIFFERENT** | The compared artefact differs; the claim cannot be evaluated here. |
| **UNVERIFIABLE** | Needs runtime measurement or tracker data. |

This is a static read-only audit: no build, no test run, no performance measurement.
Line numbers are anchored at `9469cf0b4`.

## Current status (2026-12-05, `origin/studio` `f963e21a5`)

This table supersedes the 0.9.0 verdicts for current readers. Sections 1–10 stay as the
baseline record; where they disagree with this table, the table wins.

| Item | 0.9.0 | Current | Evidence |
|---|---|---|---|
| A reopen replays transcript | FAIL | **FIXED** | `core/crates/session/src/hub/open.rs:211-217`; `core/crates/session/tests/open.rs:1139` |
| B1 failure output reaches the model | FAIL | **FIXED** (tool layer) | `bash.rs:132-157`; `execute.rs:523-534`; `tool_bash_failure.rs:41-143` |
| B2 120s default reaches bash | FAIL | **STILL FAIL** | resolver has no production caller; the bash tool is absent from the assembled registry (`tools/src/wiring.rs:113-131`) |
| C1 codegraph cap at spawn | FAIL | **PARTIAL** | slot reserved before `spawn` (`stdio.rs:277-281`); crash-held slot untested |
| C2 `spec.dir` containment | FAIL | **STILL FAIL** | lexical only (`stdio.rs:123-186`); a symlink inside the workspace escapes |
| D phantom key wording | PARTIAL | **PARTIAL** | nudge clean; `error.rs:86-90` still prints the key; no negative test |
| E red-before tests | FAIL | **PARTIAL** | A and B1 real; C1 partial; C2 and D missing |
| Perf: virtual list / delta copy / JSONL | FAIL | **STILL FAIL** | those files are unchanged since 0.9.0 |

## 11. Final acceptance findings (0.10.0 preparation)

Three findings from the 0.10.0 acceptance run belong in this record.

The assembled registry is built by `wiring::assembled_tools`, called only from
`core/crates/session/src/hub/open.rs:319` and `core/crates/cli/src/acp_runtime.rs:347`. The `builtins` and
`script` steps add no `BashTool` (`wiring.rs:113-131,200`), and the host adds none.

So the shipped agent has no bash tool. The 120s default cannot take effect, and ledger row
TOOL-025 ("bash shell tool … done") describes components rather than a shipped surface.

`spec.dir` validation is lexical (`core/crates/ext/src/mcp/stdio.rs:123-186`). A symlink that lives
inside the workspace and points outside passes the check, and the child's `cwd` follows it out.

Release bookkeeping is behind the code. The `v0.10.0` tag points at an April 2026 Go-era commit;
the Rust line uses `studio-v*`, the tree still says 0.9.0, there are no 0.10.0 notes, and 61
ledger rows are `wip`.

## Summary (baseline 0.9.0)

| # | Claim group | Status | Anchor | What it means |
|---|---|---|---|---|
| 1 | Context loss on ESC / pause / Ctrl+C / terminate / switch / rewind / reopen | **PARTIAL**; STILL PRESENT for switch/reopen | `core/crates/session/src/hub/open.rs:176-181` | Interrupts keep committed context. A reopened transcript is never replayed into the runtime. |
| 2 | Recovery rolls back to a pre-compaction snapshot | **PARTIAL** | `core/crates/state/src/sessionstore/session/save.rs:9-11` | WAL-first; no "pick the older snapshot" rule. Torn-tail corner and a missing crash+compaction test remain. |
| 3 | Compaction too frequent; Compacting on model switch; wrong percentages | **PARTIAL** | `core/crates/agent/src/window/trigger.rs:18` | 0.90 trigger plus economics gates; no time cooldown; display and trigger share one reading. |
| 4 | Update failures (7 symptoms) | **NOT PORTED** | `gui/desktop-tauri/src-tauri/Cargo.toml:22-27` | No updater plugin, routes or handoff machine. Failure modes absent, not fixed. |
| 5 | "this session is already open" | **PARTIAL** | `core/crates/acp/src/lifecycle.rs:95-102` | Lease and stable code ported; the production cross-process adapter is missing. |
| 6 | bash empty / hangs / crashes on approval | **PARTIAL**; output loss STILL PRESENT | `core/crates/agent/src/execute.rs:515-533` | Failure drops `BashError.output`; zero timeout is unbounded; approval crash not reproduced. |
| 7 | codegraph orphans / whole-drive indexing | **PARTIAL** | `core/crates/ext/src/mcp/overrides.rs:23` | Tree kill exists; the 4-instance cap is never acquired at spawn; no dir containment. |
| 8 | UI stalls (switch, scroll, 100M tokens) | **PARTIAL** | `gui/desktop-tauri/src/ui/Transcript.vue:346-350` | Directory scans removed; no virtual list, full transcript in memory, O(n) reducer copies. |
| 9 | Goal hard stop at 100 rounds + phantom key | **FIXED** ceiling; **PARTIAL** wording | `core/crates/session/src/goal/state.rs:39` | Ceiling retired; nudge fixed on an open PR; pause `Display` still prints the key. |
| 10 | Tests are theatre | **FIXED** in substance | `.github/workflows/studio-tauri.yml:57-79` | Key paths covered and frontend suites run in CI; the resume gap is not covered. |

## 1. Context loss family

Status: **PARTIAL**. Four of eight sub-claims no longer hold; two remain.

Interrupts (ESC, stop, Ctrl+C, terminate) keep committed context. The user message is persisted
at admission: `core/crates/agent/src/run.rs:436-445` calls `saver.save_admitted_message()`.

Every turn snapshots at the end regardless of outcome (`core/crates/session/src/turns.rs:691`).
A cancel therefore loses only the half-written assistant turn of that attempt, by design.

`run.rs:330` adds an assistant message only on a clean finish, and
`core/crates/serve/src/wirelog.rs:62-65` skips `reasoning`/`text` frames.

So "the user context disappeared" is false. "The partial answer disappeared" is true and is the
cancel contract.

Rewind keeps the prefix: `core/crates/session/src/recovery_applier.rs:58` rewrites to
`msgs[..boundary]`, and the commit carries a checkpoint transaction. The commit route does not
flush immediately (`core/crates/serve/src/commands.rs:307`), so the truncation lands with the next
snapshot.

Switch and reopen are still broken. Opening an existing transcript pins the file and stops
there:

```rust
// core/crates/session/src/hub/open.rs:176-181
// Go resumes into the named transcript; resume is a later wave, so
// the fresh-pin half (Go `SetSessionPath`) pins the file the next
// turn writes.
if !session_path.is_empty() {
    ctrl.set_session_path(session_path);
}
```

`set_session_path` is documented as "Points auto-save at `path` without carrying new history"
(`core/crates/session/src/turns.rs:538-542`). The loader is complete
(`core/crates/state/src/sessionstore/session/load.rs:93`) but has no caller on the desktop open path.

The frontend still renders history through the paging route. The UI therefore looks correct
while the next request carries no prior messages. This is the one place where 0.9.0 reproduces
the article's complaint in a worse form: the failure is invisible in the UI.

## 2. Crash recovery and the pre-compaction snapshot

Status: **PARTIAL**; the described mechanism no longer exists.

Persistence is WAL-first. `core/crates/state/src/sessionstore/session/save.rs:9-11` states the
invariant: "the event log mutates FIRST — a crash leaves the newer transcript authoritative".

Loading prefers the native event log and uses the JSONL checkpoint only as a floor
(`core/crates/state/src/sessionstore/session/load.rs:160-167`). No rule selects an older snapshot by
timestamp, sequence or generation. Compaction updates only the projection sidecar.

Residual: if the WAL tail is torn and the checkpoint is not a prefix of the replay, the replay
prefix wins and the tail is dropped (`load.rs:178-184`). That is corruption degradation, not a
rollback to a pre-compaction snapshot.

No integration test covers a crash concurrent with compaction. Existing crash tests cover
workspace file transactions.

## 3. Automatic compaction

Status: **PARTIAL**.

- Trigger is window × 0.90 (`core/crates/agent/src/window/trigger.rs:18,136-146`).
- Economics gates: candidate must shrink, cap at 50% of the checkpoint ceiling, fixed prefix
  needs ≥25% saving, minimum two messages (`core/crates/agent/src/window/fold.rs:688-705`).
- Repeat suppression: refold needs a new 10% increment (floor 32k, ceiling 96k), and an
  unchanged input fingerprint short-circuits (`fold.rs:670-695`).
- No time cooldown: the check runs every model round (`core/crates/agent/src/run.rs:287-291`).
- Model switch does not compact: `gui/desktop-tauri/src/port/sse.ts:637-639` posts `/model`, and the
  card comes only from a `context_maintenance` event.
- Display and trigger share one reading: `core/crates/agent/src/window/usage.rs:108-118`,
  `budget.rs:86-93`, and the panel divides by `compact_at`
  (`gui/desktop-tauri/src/ui/panels/Context.vue:48-52,172`).
- "230 compactions in a day" has no counter or breaker in the code. It is unverifiable
  statically.

## 4. Update failures

Status: **NOT PORTED**. Do not read this as "updates now work".

`gui/desktop-tauri/src-tauri/Cargo.toml:22-27` lists dialog, global-shortcut, opener and
window-state. There is no `tauri-plugin-updater`, and `tauri.conf.json:17-31` has no `updater`
section.

`core/crates/serve/src/router.rs:134-175` registers no `/update/*` or `/studio/versions` route, so
the frontend stubs fall through to 503. `docs/parity/LEDGER.md:381,411` records HOST-001/031 as
unported.

Consequences: the macOS helper `EOF`, post-update hang, "previous update still running" and
dangling-start-menu symptoms have no trigger path. The release matrix builds only `darwin/arm64`,
so the Intel-Mac white screen has no artefact.

Verify against a real installer before claiming update reliability. The release scripts and
`release-notes/studio/0.9.0.md` still describe a Go host, which contradicts this tree's Rust
build chain.

## 5. "this session is already open"

Status: **PARTIAL**.

The exact article sentence is gone. Two layers remain: an in-process transcript registry
(`core/crates/acp/src/session_registry.rs:75-106`) and a cross-process OS file lease with a
PID/writerID sidecar (`core/crates/state/src/sessionstore/session_lease.rs:610,656,767-788`).

The stable code is `busy.session_in_use` (`core/crates/acp/src/lifecycle.rs:95-102`), with a separate
`session.lease_unprovable` (`-32023`). The frontend renders
`That conversation is held elsewhere: {detail}` (`gui/desktop-tauri/src/i18n/msg/kernel.ts:296`).

Gap: `LeaseManager` is called during `session/new` (`core/crates/acp/src/session_new.rs:80-84,224-235`)
but has no production adapter in `core/crates/assembly` or `gui/apps/reasonix-studio-host`. Only the
`DoubleLease` test double exists. Whether two real windows are blocked cannot be proven here.

## 6. bash tool

Status: **PARTIAL**; the output-loss sub-claim is **STILL PRESENT**.

`BashError` carries the collected output (`core/crates/tools/src/builtin/bash.rs:89-94`) and exports a
downcast helper (`bash.rs:117-121`). The execution spine never calls it:

```rust
// core/crates/agent/src/execute.rs:515-533
let raw_err = format!("error: {err}");
let (body, raw) = bound_plain_output(&raw_err);
```

`blocked_message` matches only `BlockedError` (`core/crates/tools/src/refusal.rs:132-136`). A non-zero
exit, spawn failure or timeout therefore reaches the model without the output the command
produced. Only a test uses `bash_error` (`core/crates/tools/tests/tool_bash_delete.rs:169`).

Timeout: `core/crates/tools/src/builtin/bashrun.rs:157` builds a deadline only when the timeout is
non-zero. With both the call timeout and host cap at zero, the loop waits on `try_wait`
indefinitely (`bashrun.rs:223-246`).

The config default is 120s (`core/crates/config/src/tools.rs:11,106-108`), but nothing outside
`core/crates/config` calls `bash_timeout_seconds()`. The value never reaches `BashTool.timeout`.

Approval crash: not reproduced. `/approve` → `TurnController::approve` →
`ApprovalBroker::decide` is typed and short-circuits a missing broker
(`core/crates/serve/src/commands.rs:225-253`, `core/crates/agent/src/approval.rs:341-371`). The only
`expect`s are lock poisoning and CSPRNG id generation.

## 7. codegraph

Status: **PARTIAL**.

Present: process-tree kill on drop and close (`core/crates/ext/src/mcp/stdio.rs:669-691`), old
connection closed before replacement (`reconnect.rs:139-145`), single-flight spawn guard
(`deferred.rs:151-157`), and a workspace-root chooser that refuses a filesystem root
(`core/crates/assembly/src/host.rs:441-444`).

Missing: `MAX_CODEGRAPH_INSTANCES = 4` and `acquire_codegraph_slot()`
(`core/crates/ext/src/mcp/overrides.rs:23,125-134`) are called only from that file's tests
(`overrides.rs:212-227`). `StdioTransport::spawn` (`stdio.rs:156-192`) never acquires a slot.

Path boundary: `apply_known_overrides` fills `spec.dir` only when it is empty
(`overrides.rs:29-33`). There is no containment check, so an explicit `C:\` or a system
directory in a manifest is passed to the indexer.

No host-side watchdog recovers grandchildren that escape the tree kill.

## 8. UI stalls

Status: **PARTIAL**; the numeric claims are unverified.

Removed or reduced: listing reads metadata only (`core/crates/state/src/sessionstore/listing.rs:5-8`),
the tree is paged (50 per page, 300 cap), history uses anchored cursor paging, already-open
panes are not re-read (`gui/desktop-tauri/src/ui/App.vue:317-325`), drafts are debounced 250ms.

Remaining structural cost:

- No list virtualisation: every loaded group is a DOM node (`Transcript.vue:346-350`). The
  48-card memo in `blocks.ts` is not wired into production.
- The kernel keeps the whole message list in memory and pages only the wire payload
  (`core/crates/state/src/sessionstore/session/load.rs:151`, `history_page.rs:298`).
- The reducer copies the items array per event (`gui/desktop-tauri/src/state/session.ts:278`), so
  per-event cost grows with history.

No frontend jank watchdog exists. `progress_watch` is a kernel turn-progress signal
(`gui/desktop-tauri/src/state/stall.ts:20-28`), and feedback upload is asynchronous. The claim that
the stall detector stalls itself has no implementation to fail.

## 9. Goal mode round ceiling and the phantom key

Status: **FIXED** for the ceiling; **PARTIAL** for the wording.

`UNLIMITED_GOAL_TURNS = -1` (`core/crates/session/src/goal/state.rs:39`), and `install_goal_locked`
sets `turns_limit` to it (`core/crates/session/src/goal/machine.rs:224`).

`docs/contracts/session-format.md:2185` records that `budget_turns`, `budget_tokens`,
`goal_run_budget`, `goal_stuck` and `no_progress` are "no longer enforced" and are cleared on
restore. There is no 100-round stop to hit.

The phantom key is handled inconsistently:

- Model nudge (`core/crates/agent/src/run.rs:957` at baseline) said `The user can increase {key}`.
  PR #272 (`fix/p2-copy`) replaces it with a wording that names no tunable.
- `max_steps` is normalised to 0 and stripped from TOML (`core/crates/config/src/load.rs:139-142`,
  `core/crates/config/src/retired.rs:29-34`), and no settings screen exposes it
  (`gui/desktop-tauri/src/ui/settingScreens.test.ts:13`).
- No production code writes a positive `AgentConfig.max_steps`; only tests do.
- Residual: the user-visible pause still prints `({key}={steps})`
  (`core/crates/agent/src/error.rs:86-91`). It is unreachable while `max_steps` is 0, but the string
  is a latent phantom-key reference if the budget is re-armed.
- The Go counterpart no longer exists: the Go kernel was deleted in `179a0855b`.

## 10. Test suite

Status: **FIXED** in substance; one gap remains.

- CI runs the frontend: vitest and the Playwright shot gate
  (`.github/workflows/studio-tauri.yml:57-79,102-110`).
- Rust runs fmt, clippy `-D warnings`, workspace tests, parity and dependency checks.
- Fragile fixed sleeps were replaced by predicates (`core/crates/ext/tests/support/mod.rs:484-493`)
  and fake timers (28 frontend files). A few 30ms sleeps remain in lock simulations. No 240ms
  deadline assertion was found.
- Key paths have suites (grep counts): interrupt 34, switch/open 40, rewind 48, crash recovery
  39, compaction 38, lock 64 test files. Rust total: 275 test files, 6392 test attributes.
  Frontend: 310 test files, 1826 `it()/test()`.

The exact gap: `core/crates/session/tests/open.rs` covers opening, memory and leases, but no test
asserts that a reopened transcript reaches the first provider request. The suite is green while
the behaviour in §1 is broken — the article's point in miniature.

Tracker counts quoted by the article (117 data-loss labels, 372 open bugs) live upstream and
cannot be checked here.

## Acceptance backlog (snapshot 2026-12-05, `origin/studio` `5e668d59c`)

The verdicts below are the snapshot taken before #280 and #281 landed. Current verdicts are in
the "Current status" table above; this section is kept as the record of what was required.

"Fails today" meant the named assertion would fail at that snapshot, so it was a genuine
red-before test.

| ID | Item | Verdict (snapshot) | Evidence | Required red-before test |
|---|---|---|---|---|
| A | Opening a saved transcript puts its messages into the provider request | **FAIL** | `core/crates/session/src/hub/open.rs:176-181` pins only; no loader call; no test | `opening_a_saved_transcript_replays_it_into_the_first_request` — 2-message transcript, open, submit, assert both priors plus the new turn are in the captured request |
| B1 | `BashError.output` reaches the model on failure | **FAIL** | `core/crates/agent/src/execute.rs:515-533` still formats `error: {err}`; helper used only by `tool_bash_delete.rs:169` | `a_failed_command_still_shows_its_output` — `printf boom; exit 3`, assert the outcome contains `boom` |
| B2 | A zero timeout is capped by the 120s default | **FAIL** | No production caller of `bash_timeout_seconds()`; `BashTool.timeout` defaults to zero | `a_zero_configured_timeout_falls_back_to_the_host_cap` — zero timeout plus a 100ms test cap ends at the cap |
| C1 | `MAX_CODEGRAPH_INSTANCES` refuses the fifth spawn | **FAIL** | `acquire_codegraph_slot` only in `overrides.rs:212-227` tests; `stdio.rs:156-192` never acquires | `a_fifth_codegraph_instance_is_refused_at_spawn` — five spawns, fifth returns the cap error |
| C2 | An explicit `spec.dir` must stay inside the workspace | **FAIL** | `overrides.rs:29-33` fills empty dirs only; no containment | `a_spec_dir_outside_the_workspace_is_refused` — `dir = "C:\\"` refused |
| D | The nudge names no retired key | **PARTIAL** | PR #272 open; wording fixed; no test; `error.rs:86-91` still prints the key | `the_round_limit_nudge_names_no_tunable` — no `increase` and no `max_steps`; plus a `Display` assertion |
| E | Every fix above is guarded by a failing-before test | **FAIL** | None of A–D ships such a test | Run each test above against the parent commit and observe red |

Policy: a fix that changes behaviour without one of these assertions does not pass acceptance,
regardless of CI colour. "Not ported" items stay out of this backlog until the slice is ported,
because a missing feature cannot be tested.

## Method and limitations

- Static read-only review of the tree, tests, workflows and parity ledger.
- No `cargo build`, no `cargo test`, no `pnpm`, no measured latency or memory.
- Shipped path taken as Tauri shell → `reasonix-studio-host` sidecar → `core/crates/*`.
- Upstream issues were deliberately not looked up; only behaviour was verified. The audit cannot
  say whether a given upstream issue was closed, only whether its behaviour exists here.
- Timing claims ("10 seconds", "18.5ms", "100M tokens") are unverifiable statically: a static
  read can show an unbounded structure but cannot prove a freeze.
- Group 4 depends on what the installer actually ships. The tree's build chain contradicts some
  release-script comments, so it is flagged for installer-level review.

## Incremental verification log

| Date | Base | Change reviewed | Re-verdict |
|---|---|---|---|
| 2026-12-05 | `9469cf0b4` | Initial ten-group audit | Baseline table |
| 2026-12-05 | `5e668d59c` | Re-check of A–E; PR #272 inspected | A, B1, B2, C1, C2 fail; D partial; E fails |
| 2026-12-05 | `f963e21a5` | #281 resume, #280 bash tails/timeout/codegraph gate | A fixed; B1 fixed; B2, C2 still fail; C1, D, E partial |

## Re-verification checklist

When a migration commit lands, run these against the new tip and update the log:

- `git log --oneline <last>..origin/studio -- core/crates/session/src/hub/open.rs` — did A change?
- `git log --oneline <last>..origin/studio -- core/crates/agent/src/execute.rs core/crates/tools/src/builtin/bashrun.rs` — B1/B2.
- `git log --oneline <last>..origin/studio -- core/crates/ext/src/mcp/stdio.rs core/crates/ext/src/mcp/overrides.rs` — C1/C2.
- `git log --oneline <last>..origin/studio -- core/crates/agent/src/run.rs core/crates/agent/src/error.rs` — D.
- For each, confirm a test exists and fails on its parent commit before accepting the fix.
