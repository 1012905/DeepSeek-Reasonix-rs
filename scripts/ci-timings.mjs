#!/usr/bin/env node
// Report where a GitHub Actions run spends its time, so a slow gate can be
// argued about with numbers instead of impressions.
//
// The distinction that matters is the one GitHub's UI blurs: a job's
// `started_at` is runner pickup, while the run's `created_at` is when the
// workflow was queued. Reporting one number hides the other, and a rerun of a
// failed attempt inherits the original `created_at`, so "queue time" on an
// attempt after the first is not queue time at all. Missing timestamps stay
// `unknown`; they are never summed as zero.
//
// Usage:
//   node scripts/ci-timings.mjs --repo owner/name --run 12345 [--run 12346 ...] [--json out.json]
// Reads `GH_TOKEN` (or `GITHUB_TOKEN`) for the API; anonymous reads work on a
// public repository.

import { writeFileSync } from "node:fs";
import { pathToFileURL } from "node:url";

const UNKNOWN = "unknown";

export function parseArgs(argv) {
  const opts = { repo: null, runs: [], json: null };
  for (let i = 0; i < argv.length; i += 1) {
    const flag = argv[i];
    if (flag === "--repo") opts.repo = argv[++i];
    else if (flag === "--run") opts.runs.push(argv[++i]);
    else if (flag === "--json") opts.json = argv[++i];
    else {
      console.error(`unknown argument: ${flag}`);
      return null;
    }
  }
  if (!opts.repo || opts.runs.length === 0) return null;
  return opts;
}

function stamp(text) {
  if (typeof text !== "string" || text === "") return null;
  const ms = Date.parse(text);
  return Number.isNaN(ms) ? null : ms;
}

function seconds(from, to) {
  if (from === null || to === null) return null;
  const delta = (to - from) / 1000;
  return delta < 0 ? null : Math.round(delta);
}

/// One job, reduced to the three durations that are actually distinguishable.
export function summarizeJob(job, run) {
  const started = stamp(job.started_at);
  const completed = stamp(job.completed_at);
  const created = stamp(run.created_at);
  const attempt = Number(run.run_attempt ?? 1);
  return {
    // GitHub gives a copied job result a fresh id on every attempt, so the
    // identity that survives a rerun is the name plus when it actually ran.
    key: `${job.name}|${job.started_at ?? "unfinished"}`,
    name: job.name,
    status: job.status,
    conclusion: job.conclusion ?? UNKNOWN,
    since_queued: attempt === 1 ? seconds(created, started) : null,
    execution: seconds(started, completed),
    wall: attempt === 1 ? seconds(created, completed) : null,
    attempt,
    runner: job.runner_name ?? UNKNOWN,
  };
}

/// Deduplicate copied results across attempts: the same job, on the same
/// runner, with the same start timestamp is one execution, not two.
export function dedupe(rows) {
  const seen = new Map();
  for (const row of rows) {
    if (!seen.has(row.key)) seen.set(row.key, row);
  }
  return [...seen.values()];
}

function cell(value) {
  return value === null ? UNKNOWN : `${value}s`;
}

export function renderTable(rows) {
  const named = [...rows].sort((a, b) => (b.execution ?? -1) - (a.execution ?? -1));
  const lines = named.map((row) =>
    [row.name, cell(row.since_queued), cell(row.execution), row.conclusion, `attempt ${row.attempt}`].join("\t"),
  );
  const total = named.reduce((sum, row) => sum + (row.execution ?? 0), 0);
  const unknown = named.filter((row) => row.execution === null).length;
  const header = ["job", "since-queued", "execution", "conclusion", "attempt"].join("\t");
  const footer = `total execution ${total}s across ${named.length} job(s)` +
    (unknown ? `, ${unknown} without a completion timestamp` : "");
  return [header, ...lines, footer].join("\n");
}

export async function fetchRun(repo, runId, { token = process.env.GH_TOKEN || process.env.GITHUB_TOKEN, fetchImpl = fetch } = {}) {
  const headers = { "User-Agent": "reasonix-ci-timings", Accept: "application/vnd.github+json" };
  if (token) headers.Authorization = `Bearer ${token}`;
  const runUrl = `https://api.github.com/repos/${repo}/actions/runs/${runId}`;
  const runResponse = await fetchImpl(`${runUrl}/jobs?per_page=100`, { headers });
  if (!runResponse.ok) throw new Error(`jobs for run ${runId}: HTTP ${runResponse.status}`);
  const jobs = (await runResponse.json()).jobs ?? [];
  const runResponse2 = await fetchImpl(runUrl, { headers });
  if (!runResponse2.ok) throw new Error(`run ${runId}: HTTP ${runResponse2.status}`);
  return { run: await runResponse2.json(), jobs };
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  const opts = parseArgs(process.argv.slice(2));
  if (!opts) {
    console.error("usage: node scripts/ci-timings.mjs --repo owner/name --run ID [--run ID ...] [--json out.json]");
    process.exit(2);
  }
  const rows = [];
  try {
    for (const runId of opts.runs) {
      const { run, jobs } = await fetchRun(opts.repo, runId);
      for (const job of jobs) rows.push(summarizeJob(job, run));
    }
  } catch (error) {
    console.error(`ci-timings: ${error.message}`);
    process.exit(1);
  }
  const unique = dedupe(rows);
  console.log(renderTable(unique));
  if (opts.json) {
    writeFileSync(opts.json, `${JSON.stringify(unique, null, 2)}\n`);
    console.error(`wrote ${unique.length} job row(s) to ${opts.json}`);
  }
}
