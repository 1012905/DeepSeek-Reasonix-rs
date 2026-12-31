---
owner: @SivanCola
backup: @esengine
status: active
reviewed: 2026-12-20
---

# CI mergeability runbook

Reading GitHub's merge verdicts on `1012905/DeepSeek-Reasonix-rs` correctly, and the mechanics of
changing them: which endpoint reports what, what satisfies a required check, and what a write to
branch protection accepts. Every claim here was measured on this repository, and the PR number or
date beside it is the record of that measurement. This is reference material for a run that is
going wrong, not a gate.

## 1. Owners

| Role | Person | Responsibility |
| --- | --- | --- |
| Doc owner | @SivanCola | Keeps every measured claim true against the API as it behaves now. |
| Backup | @esengine | Re-measures a claim when the owner cannot, and updates `reviewed`. |

## 2. Preconditions

- The branch is `main`, and `main` uses **classic branch protection, not a ruleset**. Measured
  2026-12-20: `/rulesets` and `/rules/branches/main` both return `[]`.
- The token needs no `workflow` scope to merge a PR that edits `.github/workflows/**`. Measured:
  #467, #479, #486 and #487 all landed workflow-file changes with scopes `gist, read:org, repo, user`.
- Before any write to protection, a dated snapshot of the current protection body exists, so the
  change is one `PUT` to revert.

## 3. Steps

### 3.1 A PR is `blocked` with everything green

`mergeable_state=blocked` while every required context reports success is a stale mergeability
evaluation, not a policy statement. Do not chase contexts. Remedy order: a new head SHA (rebase and
push) → close and reopen → support ticket.

```bash
git rebase --onto origin/main <base> <branch>
git push --force-with-lease
```

Measured on #470: `blocked` → `mergeable: null` (the async recompute in flight) → `clean` within
about 90 seconds of a rebased push, with no close-and-reopen needed.

### 3.2 Enumerate what a commit actually reported

Use `commits/<sha>/check-runs` for the reported contexts. `commits/<sha>/status` returns only
legacy commit statuses, so against an Actions-based required list it reports every required context
as missing and yields a confident wrong diagnosis — the contexts exist, that endpoint cannot see them.

### 3.3 Know what satisfies and what locks

- A required context in state `skipped` satisfies the rule. Measured: #479 merged with three skipped
  contexts, #487 with two.
- A required context with no check run at all blocks the PR permanently: nothing can report it.
- `pull_request` runs read the workflow from the **head branch**, so requiring a context that exists
  only in a newer `main` locks every PR branched before it — and with `enforce_admins=true` not even
  an admin can merge one.
- Measured on #486: after `remote-worker` became required, that PR's head carried no such row.
  Rebasing onto a `main` containing the job made the row appear as `skipping`, and the PR went `clean`.

### 3.4 Add a required context

Land the job in `main`, rebase every in-flight branch, confirm a row exists on a live open PR, then
apply it with the snapshot from §2 taken first. Build the `PUT` body from a live `GET` and mutate
only `contexts`. Four write-only quirks, each measured 2026-12-20 as a 422 from the write path:

- `required_status_checks.checks[].app_id` may not be `null` on write; omit `checks`, and the `GET`'s
  rich form still shows the app pin afterward.
- `restrictions` must be supplied as `null`.
- `dismissal_restrictions` is organization-only; this is a personal repo.
- The read key is `require_code_owner_reviews`, and `required_signatures` is a separate endpoint.

### 3.5 Treat a transient API failure as a retry, not a verdict

Observed here: `graphql` HTTP 504 on `gh issue view` while REST for the same object succeeded, and
`gh pr checks` returning an empty body mid-run. Retry, and require a plausible row count before
concluding anything from "no pending".

### 3.6 Rerun or fix

Rerun-onable infrastructure signatures, all seen here: `Failed to connect to github.com port 443`,
`RPC failed; curl 92 HTTP/2 stream ... CANCEL`, `fatal: early EOF`, `bad pack header`,
`GnuTLS recv error (-110)`, cargo-deny's `failed to fetch advisory database`, and the ubuntu 26.04
`libwebkit2gtk-4.1-dev` apt failure. An assertion failure is never rerun to green. A job whose
`steps` array is empty was never picked up by a runner: rerun that job rather than bisecting.

### 3.7 Do not schedule automation on `pull_request_target`

Every `pull_request_target` run here has been `startup_failure` since 2026-12-05, with 0 jobs and no
error field; a workflow-file re-index push on 2026-12-09 did not help. New automation uses `schedule`
and `workflow_dispatch`. Until the ticket closes, the author gate, area labels and version labels
stay inert.

## 4. Verification

- A protection write took: read back `{contexts count, strict, enforce_admins,
  required_approving_review_count, app_id pin}` from a fresh `GET` after every write.
- The required set as of 2026-12-20 is these 14 contexts:

| Group | Contexts |
| --- | --- |
| Kernel | `changes`, `govulncheck`, `lint`, `race` |
| Build matrix | `sdk (ubuntu-latest)`, `sdk (windows-latest)` |
| Test matrix | `test (macos-latest)`, `test (ubuntu-latest)`, `test (windows-latest)` |
| Code scanning | `Analyze (rust)`, `Analyze (javascript-typescript)`, `Analyze (actions)` |
| Studio and worker | `studio-shell-windows`, `remote-worker` |

`release-notes-scripts-windows` sits outside that set on purpose. It runs the same suites as
`release-notes-scripts` on a second OS and reports only: requiring a context that a pull
request's own workflow version never emitted leaves that request unmergeable even for an admin
(§3.3, measured on #486), and a lane branched before this job existed cannot emit its context.

- A stale evaluation cleared: `mergeable_state` reached `clean`, or passed through `mergeable: null`
  on the way there (§3.1).
- A newly required context is safe to require: a check run row exists on a live open PR, even as
  `skipping` (§3.3).

## 5. Recovery

- Revert a protection write by `PUT`-ing the snapshot taken before it, then re-run §4.
- A PR locked by a context its head cannot produce is recovered by rebasing onto a `main` that
  carries the job, never by dropping the context from the required set.
- A lock that survives both §3.1 remedies is a support ticket, not another push.

## 6. What this runbook does not close

It records mechanics, not product decisions. Two open items are named here so a reader does not
mistake a mechanic for an answer:

- The product decision in issue #480 — `agent-tui` / `rstui` / `ReasonixTUI-*` naming against what
  the terminal's own `AGENTS.md` says upstream; the imported copy left the tree with ADR 0010.
- The GitHub Support ticket for §3.7, which is the only thing that ends `pull_request_target`
  being inert.

## 7. Evidence claims that went wrong on this repository

The standing instructions state four evidence rules. The measurements behind
them live here, because an incident belongs with the runbook that reads it and
not in a file loaded every turn.

| Rule | What it guards | How it was measured wrong here |
| --- | --- | --- |
| A guard runs on the change class it guards | A changed-path filter must include the files its pin protects. | The RFC 7693 vectors were absent from the release job's test step (#486), and the `scripts` filter excluded `ci.yml`, `deploy-remote.yml` and `workers/` (#487). `scripts/ci-automation.test.mjs` holds the filters, so a new or moved pin names the path list that makes it run. |
| A verdict needs a positive marker | Evidence is a `test result:` line, `${PIPESTATUS[0]}`, and `actions/runs/<id>` reporting `status == completed` with a conclusion. | A truncated log tail, an empty `gh pr checks` body, a job whose `steps` array is empty, and a completion notice that arrived while the process was still running were each read as a pass. A leg that consumes a download now pins the declared size and a digest before it verifies anything (#488). |
| Evidence names its range | A review or a restatement must be shown to cover the commit it describes. | A merged docs PR was reported as adding a Rust `--bundle-tui` argument, and its commit touched no `.rs` file (#479). Show the range contains the commit with `git merge-base --is-ancestor <sha> HEAD`, and show the change itself with `git show --name-only <sha>`. |
| A test does not earn an artifact | A committed fixture carries the minimum derived bytes, never a build product. | A lane proposed a `.gitignore` negation to commit a 502 KB published installer. The accepted fixture is the published `.minisign` sidecar plus the 64-byte digest (#483, closed by #484, #486 and #488). A live-asset leg downloads at run time inside CI and states what it proves without claiming the artifact is safe. |

One note on the last rule's range check: this repository squash-merges, so
`git merge-base --is-ancestor origin/<lane> origin/main` reports false for a
lane that did land. That command proves a commit is in the current checkout's
history, which is what §7's third row needs. It never proves a branch was
merged, and a lane that read it that way nearly discarded a reusable worktree.

### 7.1 Two gates that hold a letter and not a substance

Both are §7's first rule read forward instead of back: a guard that runs, and
not on the change class it stands for. Measured on `8c8188cf7e` (2026-12-20);
neither reading comes out of the tree, which is why each one gets a line here.

**Wire parity: the rows are checked, the pair set is not.**

- Holds: every `ReadyPair` is compared in both directions and must read a
  non-empty field set, and every row names a reason and two files.
- Does not hold: `xtask/src/lint/wireparity_table.rs` is the only record of a
  declared pair, so deleting a row deletes a subject instead of failing. The
  counts are printed and never pinned — a clean run says
  `clean (390 baselined findings, 185 pending wire pairs)` — so a lane that
  drops a `PendingRow` without adding a `ReadyPair` improves the figure for
  owed work and reddens nothing.
- Measured at `8c8188cf7e`: 131 READY rows, 185 PENDING rows, 1 RETIRED row,
  and all 185 PENDING names resolve to live `export interface` declarations, so
  no row is already obsolete. PR #517 (merged `c39cd21ad4`) moved 30 rows from
  PENDING to READY, a number readable only by counting literals in its diff:
  30 `ReadyPair {` added, 30 `PendingRow {` removed, none the other way.
- No conservation guard exists, deliberately, because there is no universe to
  check a deletion against:
  - all 317 `go_file` literals the table names sit under `internal/` or `cmd/`,
    and none of them is in the tree, so no file on disk anchors any row;
  - the 42 TS files the table names export 385 interfaces, 71 of them in no
    row, and TS cannot be the superset: 22 of those 71 have a same-named Rust
    type (`wire.ts:Approval`) and 49 have none (`remote.ts:RemoteAsk`), and the
    two are structurally alike in the TS text;
  - one name legitimately holds two rows — `ExtensionViewNode`, from two Go
    origins collapsing into one mirror — so "one row per name" is false;
  - `Core/crates/contract/src/eventwire_manifest.json` (67 types) shares no
    name with PENDING, so the event-wire authority is a disjoint population.
- Closing it needs a pair universe declared outside the table: a Go-ancestry
  marker, or a ported pair inventory. A pinned count is not the fix — it
  breaks on the next legitimate promotion and then gets edited, which is the
  same hole one more time.

**Parity ledger: evidence is required, and never resolved.**

- Holds: `cargo xtask parity --check` fails a `done` row whose Evidence cell is
  empty, or `pending`, `-`, `—`. The violation names the row and never the
  reference it cites: clearing EXT-051's cell reports
  `done row EXT-051 needs evidence (test name or command)` inside
  `FAILED (1 violation(s) over 694 rows)`.
- Does not hold: nothing resolves the cell. `xtask/src/ledger.rs` reads exactly
  one file, the ledger, and its evidence test is emptiness plus placeholder
  strings, so a `done` row citing a test no file contains passes — measured by
  adding such a row on #520 (merged `633ccecca9`): exit 0, the row count rising
  from 694 to 695.
- `AGENTS.md` §Parity ledger says a `done` row needs evidence, "a test name or
  a reproducing command". The gate holds the first half of that sentence and
  not the second, and 657 `done` rows at this base rest on the second half
  being true on its own.
- Resolving it means matching each cited name against `git ls-files` plus a
  test-name index that survives renames — and the cells are prose, not tokens:
  EXT-051 names seven tests inside one paragraph, all seven present in
  `Core/crates/ext/src/skill/removal.rs`. That index is why the check was not
  built in passing.
