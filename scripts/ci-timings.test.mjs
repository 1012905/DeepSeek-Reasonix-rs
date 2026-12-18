import assert from "node:assert/strict";
import { test } from "node:test";

import { dedupe, parseArgs, renderTable, summarizeJob } from "./ci-timings.mjs";

const run = { created_at: "2026-12-18T06:00:00Z", run_attempt: 1 };

test("a first-attempt job reports queue time apart from execution", () => {
  const row = summarizeJob(
    {
      name: "test (ubuntu-latest)",
      status: "completed",
      conclusion: "success",
      started_at: "2026-12-18T06:01:00Z",
      completed_at: "2026-12-18T06:07:00Z",
    },
    run,
  );
  assert.equal(row.since_queued, 60);
  assert.equal(row.execution, 360);
  assert.equal(row.wall, 420);
});

test("a rerun reports execution only, because its run was created earlier", () => {
  const row = summarizeJob(
    {
      name: "lint",
      status: "completed",
      started_at: "2026-12-18T07:00:00Z",
      completed_at: "2026-12-18T07:00:30Z",
    },
    { created_at: "2026-12-18T06:00:00Z", run_attempt: 2 },
  );
  assert.equal(row.since_queued, null);
  assert.equal(row.wall, null);
  assert.equal(row.execution, 30);
});

test("a missing timestamp stays unknown instead of becoming zero", () => {
  const row = summarizeJob({ name: "build", status: "in_progress", started_at: "" }, run);
  assert.equal(row.execution, null);
  assert.equal(row.since_queued, null);
  assert.match(renderTable([row]), /unknown/);
});

test("a copied job result counts as one execution", () => {
  const job = {
    name: "test (windows-latest)",
    status: "completed",
    started_at: "2026-12-18T06:02:00Z",
    completed_at: "2026-12-18T06:09:00Z",
  };
  const again = { ...job, completed_at: "2026-12-18T06:09:00Z" };
  const rows = dedupe([summarizeJob(job, run), summarizeJob(again, run)]);
  assert.equal(rows.length, 1);
  const distinct = dedupe([
    summarizeJob(job, run),
    summarizeJob({ ...job, started_at: "2026-12-18T06:40:00Z" }, run),
  ]);
  assert.equal(distinct.length, 2);
});

test("the table leads with the slowest job and totals execution", () => {
  const table = renderTable([
    summarizeJob({ name: "fast", status: "completed", started_at: "2026-12-18T06:00:00Z", completed_at: "2026-12-18T06:00:10Z" }, run),
    summarizeJob({ name: "slow", status: "completed", started_at: "2026-12-18T06:00:00Z", completed_at: "2026-12-18T06:10:00Z" }, run),
  ]);
  const lines = table.split("\n");
  assert.equal(lines[1].startsWith("slow"), true);
  assert.match(lines.at(-1), /total execution 610s across 2 job\(s\)/);
});

test("the CLI refuses to guess a repository or a run", () => {
  assert.equal(parseArgs(["--run", "1"]), null);
  assert.equal(parseArgs(["--repo", "a/b"]), null);
  assert.deepEqual(parseArgs(["--repo", "a/b", "--run", "1"]), { repo: "a/b", runs: ["1"], json: null });
});
