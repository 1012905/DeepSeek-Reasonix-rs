---
owner: @esengine
backup: @SivanCola
status: active
reviewed: 2026-12-18
---

# Studio CI timings

`scripts/ci-timings.mjs` reads a GitHub Actions run through the API and prints where its minutes
went: one row per job, slowest first, with the wait for a runner kept apart from the time the job
spent running. It exists because "the gate is slow" was being argued from impressions, and the
Actions UI reports one wall-clock number per job that hides which of the two the minute belongs to.

The script is read-only. It never reruns, cancels, or retries anything.

## 1. Owners

| Role | Person | Responsibility |
| --- | --- | --- |
| Doc and script owner | @esengine | Keeps the reading rules in this file true against `scripts/ci-timings.mjs`. |
| Backup | @SivanCola | Runs it and re-measures when the owner is unavailable. |

## 2. Running it

```bash
node scripts/ci-timings.mjs --repo 1012905/DeepSeek-Reasonix-rs --run <id> [--run <id>] [--json out.json]
```

| Argument | Meaning |
| --- | --- |
| `--repo owner/name` | Required. The script never guesses it, so a run id from a fork cannot be read as a run from this repository. |
| `--run <id>` | Required, repeatable. Every id is fetched and reduced into one table, so comparing a push run with its PR twin is one command. |
| `--json <path>` | Optional. Writes the same deduplicated rows the table is built from, so the numbers can be diffed or fed to another command. The count it wrote is reported on stderr, keeping stdout parseable. |

Find the ids first; the run id is `databaseId`, not the number the Actions page shows in its title:

```bash
gh run list --limit 20 --json databaseId,workflowName,displayTitle,createdAt,event \
  --jq '.[] | "\(.databaseId) \(.workflowName) \(.event)"'
```

Authentication is `GH_TOKEN` or `GITHUB_TOKEN`, read from the environment. Anonymous reads work on a
public repository, and the rate limit is the anonymous one. Exit codes: `0` a table was rendered,
`1` an API call failed (the reason goes to stderr, nothing to stdout), `2` the arguments were
incomplete. Unit tests: `node --test scripts/ci-timings.test.mjs`, and that file is in the
`node --test` list `.github/workflows/ci.yml` runs, so a regression in the arithmetic fails the gate.

## 3. The two clocks

A job carries `started_at` (runner pickup) and `completed_at` (last step finished). The run carries
`created_at` (workflow queued). The script reports the two intervals that are actually distinct:

| Column | Interval | What it is |
| --- | --- | --- |
| `since-queued` | `run.created_at` → `job.started_at`, attempt 1 only | How long the job waited before a runner picked it up. |
| `execution` | `job.started_at` → `job.completed_at` | What the job did. This is the only number worth arguing about. |
| `attempt` | `run.run_attempt` | Whether the queue column may be read at all. |

Three rules decide how a row may be read, and each is a refusal to print a number that means
something else:

- **A rerun has no queue time.** Rerunning a failed attempt keeps the original `created_at` and gives
  the jobs fresh start stamps, so the interval measures "how long ago the run was first created",
  which is nothing at all. The script reports `unknown` rather than that number.
- **The trap is concrete, not hypothetical.** Run 50163481657 (§4) was created 21:36:41Z and its
  `test (macos-latest)` leg started 22:20:46Z, so a naive "since queued" would print 2645s of
  waiting for a job that had already run and failed in earlier attempts.
- **A missing timestamp stays `unknown`.** A skipped or in-progress job has no `completed_at`; summing
  it as 0 would silently shrink a total. The footer names how many rows lack one.
- **A copied job result is one execution.** GitHub gives a job result copied into a later attempt a
  new id, so identity here is `name + started_at`. Passing two `--run` ids keeps two rows for jobs
  that genuinely ran twice, and collapses the same execution listed more than once.

One more reading caveat, not a bug in the script: `since-queued` is measured from the **run**, not
from the end of the job's dependencies. For a root job it is runner queue. For a job behind a
`needs:` chain it also carries every upstream leg, and any environment-approval gate — the release
run's `sign, publish and update the catalog` reads 1140s that way, because the three build legs and
the `studio-release` approval came first (§4). Queue claims belong to root jobs.

## 4. Measured on this repository, 2026-12-18

Every table below is the script's own stdout, run against runs fetched the same day. Nothing here is
hand-edited or rounded.

`CI` push on `main`, run 50243493175 (success, attempt 1, 11 jobs). The `test` legs are the gate, and
the queue is 26–41s against 330–653s of work:

```
job	since-queued	execution	conclusion	attempt
test (macos-latest)	26s	653s	success	attempt 1
test (windows-latest)	27s	393s	success	attempt 1
test (ubuntu-latest)	31s	330s	success	attempt 1
studio-shell-windows	28s	189s	success	attempt 1
lint	28s	32s	success	attempt 1
release-notes-scripts	41s	22s	success	attempt 1
changes	7s	16s	success	attempt 1
race	22s	5s	success	attempt 1
sdk (windows-latest)	2s	3s	success	attempt 1
govulncheck	6s	3s	success	attempt 1
sdk (ubuntu-latest)	6s	2s	success	attempt 1
total execution 1648s across 11 job(s)
```

The same workflow on a pull request, run 50241422888 (success, attempt 1) — same shape, same verdict:
this gate is execution-bound, not queue-bound:

```
job	since-queued	execution	conclusion	attempt
test (windows-latest)	27s	615s	success	attempt 1
test (macos-latest)	28s	436s	success	attempt 1
test (ubuntu-latest)	44s	265s	success	attempt 1
studio-shell-windows	27s	243s	success	attempt 1
lint	31s	25s	success	attempt 1
changes	8s	17s	success	attempt 1
release-notes-scripts	27s	16s	success	attempt 1
race	7s	3s	success	attempt 1
sdk (ubuntu-latest)	20s	3s	success	attempt 1
sdk (windows-latest)	3s	3s	success	attempt 1
govulncheck	8s	3s	success	attempt 1
total execution 1629s across 11 job(s)
```

Both runs in one command, to show the deduplication boundary — 22 rows, because each leg genuinely
executed once per run rather than being copied:

```bash
node scripts/ci-timings.mjs --repo 1012905/DeepSeek-Reasonix-rs --run 50243493175 --run 50241422888
```

```
total execution 3277s across 22 job(s)
```

`Release Studio (Tauri)` for `studio-v1.0.0-alpha.7`, run 50243627193 — the shape that makes the
queue column need §3's last caveat. The publish job's 1140s is the three build legs plus the
`studio-release` approval, not a runner shortage; its own work is 64s:

```
job	since-queued	execution	conclusion	attempt
build (windows-amd64)	23s	1115s	success	attempt 1
build (darwin-arm64)	24s	887s	success	attempt 1
build (linux-amd64)	27s	759s	success	attempt 1
sign, publish and update the catalog	1140s	64s	success	attempt 1
resolve Studio release	6s	14s	success	attempt 1
total execution 2839s across 5 job(s)
```

Run 50163481657, `CI` on a pull request at attempt 4 — every queue cell `unknown` because the run
predates its own reruns, and two rows without a completion timestamp because those legs were skipped:

```
job	since-queued	execution	conclusion	attempt
test (windows-latest)	unknown	574s	success	attempt 4
test (macos-latest)	unknown	496s	failure	attempt 4
test (ubuntu-latest)	unknown	344s	success	attempt 4
lint	unknown	26s	success	attempt 4
changes	unknown	17s	success	attempt 4
sdk (ubuntu-latest)	unknown	5s	success	attempt 4
sdk (windows-latest)	unknown	4s	success	attempt 4
govulncheck	unknown	3s	success	attempt 4
race	unknown	2s	success	attempt 4
release-notes-scripts	unknown	unknown	skipped	attempt 4
studio-shell-windows	unknown	unknown	skipped	attempt 4
total execution 1471s across 11 job(s), 2 without a completion timestamp
```

Run 50241422901, `PR gate and labels` on `pull_request_target` — the run that is the point of §6.
It has no jobs, so the table is a header and a zero total, and the exit code is still 0:

```
job	since-queued	execution	conclusion	attempt
total execution 0s across 0 job(s)
```

The same workflow when it still worked, run 46969210362 of 2026-12-02, read the same way:

```
job	since-queued	execution	conclusion	attempt
gate	3s	10s	success	attempt 1
area-label	3s	7s	success	attempt 1
version-label	3s	6s	success	attempt 1
total execution 23s across 3 job(s)
```

## 5. `fetch failed` on a host that intercepts TLS

On the development host this file was written on, the script exited 1 with `ci-timings: fetch failed`
while `gh` and `curl` reached the API without complaint. The cause is visible only through
`error.cause`: `unable to get local issuer certificate`. Node does not read the Windows certificate
store, and that store holds a locally installed interception root
(`CN=Steamcommunity302 - 2026 ECC Root`), which is the issuer `api.github.com` answers under there.
`gh` and `curl` trust it, Node does not.

That is an environment condition, not a repository one, and this file records it rather than
papering over it: do not disable certificate verification for a tool that reads a token from the
environment. Export the intercepting root from the trust store the browser and `curl` already use and
point Node at it for the one command:

```bash
NODE_EXTRA_CA_CERTS="$TEMP/mitm-ca.pem" \
  node scripts/ci-timings.mjs --repo 1012905/DeepSeek-Reasonix-rs --run <id>
```

A network where `raw.githubusercontent.com` is unreachable is a different failure and a real one —
`docs/blockers.md` B24 records what it costs the Studio update channel, which is served there.

## 6. The gap this file does not close

Nothing in this repository detects a workflow that is **entirely** dead, and this script does not add
that detection: it measures the time a run spent, and a run that produced no jobs spends none.

`PR gate and labels` is the proof. On 2026-12-18 the workflow reports 901 runs, and the split by
event and conclusion over its whole history is 305 `pull_request_target` successes up to
2026-12-02T20:58:20Z, 13 cancellations, and 582 `startup_failure` runs from 2026-12-02T22:55:55Z on —
each of those 582 with no job at all.

Measured on run 50241422901: the jobs endpoint counts 0, `gh run view --log-failed` answers
`failed to get run log: log not found`, the annotations endpoint 404s because annotations attach to
jobs and this run has none, and `gh run view` explains the failure as "This run likely failed because
of a workflow file issue" — a guess pointing at the wrong cause. The policy sentence B23 quotes is on
the run's web page, which nobody was reading.

GitHub's default policy started refusing the event partway through the repository's life; the gate
that closed pull requests on 2026-12-02 closed nothing after that, and no check, badge or alert ever
noticed, because a workflow that never starts a job is not a required check anyone reports on.
`gh run list` prints those 582 rows as `startup_failure` in a column nobody reads, which is exactly
the table §2 uses to find run ids.

The fix, and the decision to take it rather than loosen the repository's Actions policy, is recorded
as **B23** in `docs/blockers.md`; the run in §4 that prints three rows again is that fix landing on
`pull_request`.

What remains open after B23 is this file's own limit: the timings report answers "where did the
minutes go", and it stays silent about "there were no minutes because nothing ran". A detector for
that — a scheduled read of each workflow's recent runs asserting a non-zero job count — is not
implemented here, and nothing in the tree claims otherwise.

The static half of that gap is closed, and it is a different check: `scripts/workflow-expressions.test.mjs`
reddens a pull request over the two constructs that make GitHub refuse to parse a file at all, read
from each value's node path. It runs at review time, so it never sees a run, and a workflow killed by
policy rather than by syntax stays invisible to it. The two families are told apart by the registered
name: a file GitHub parsed adopts its `name:`, and one it never parsed keeps its path.

| Name | Kind | Used by |
| --- | --- | --- |
| `scripts/ci-timings.mjs` | script | this file's command; reads `GH_TOKEN` / `GITHUB_TOKEN` |
| `scripts/ci-timings.test.mjs` | unit test | `release-notes-scripts` job's `node --test` list in `.github/workflows/ci.yml` |
| `scripts/workflow-expressions.test.mjs` | unit test | the same `node --test` list; reads every `.github/workflows/*.yml` |
| `GH_TOKEN` | environment variable | optional; raises the API rate limit on a private or throttled read |
