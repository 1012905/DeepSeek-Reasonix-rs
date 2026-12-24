// The dashboard's read side: the release baseline, the overview counters and
// the telemetry aggregates, plus the form schemas a mutating handler parses.
// Renders nothing; a page composes these and hands the rows to `stats`.
import { z } from "zod";
import type { Env } from "./env";
import { currentWindowSince, developmentGroupSQL, diagnosticWindowWhere } from "./diagnostics_v2";
import { telemetryTableNames, type ClientSurfaceName } from "./telemetry_schema";

export const UserAction = z.object({
  action: z.enum(["role", "delete"]),
  userId: z.coerce.number().int().positive(),
  role: z.enum(["pending", "viewer", "admin"]).optional(),
});

export const GroupAction = z.object({
  action: z.enum(["status", "delete", "note", "resolution", "severity"]),
  status: z.enum(["open", "resolved", "ignored"]).optional(),
  note: z.string().max(500).optional(),
  resolvedIn: z.string().max(64).optional(),
  severity: z.enum(["low", "medium", "high", "critical"]).optional(),
});

export async function formObject(request: Request): Promise<Record<string, string>> {
  const form = await request.formData();
  const out: Record<string, string> = {};
  for (const [k, v] of form) out[k] = typeof v === "string" ? v : "";
  return out;
}

type ParsedVersion = {
  version: string;
  major: number;
  minor: number;
  patch: number;
};

function parseReleaseVersion(version: string): ParsedVersion | null {
  // The dashboard's "latest" lane is for shipped stable builds. Development,
  // prerelease, and build-metadata values remain visible in version facets but
  // must not become the release baseline used for regression triage.
  const m = version.trim().match(/^v?(\d+)\.(\d+)\.(\d+)$/);
  if (!m) return null;
  return {
    version,
    major: Number(m[1]),
    minor: Number(m[2]),
    patch: Number(m[3]),
  };
}

export function newestReleaseVersion(versions: string[]): string {
  const parsed = versions
    .filter((v) => v && v.toLowerCase() !== "dev")
    .map(parseReleaseVersion)
    .filter((v): v is ParsedVersion => v !== null);
  parsed.sort(
    (a, b) =>
      b.major - a.major ||
      b.minor - a.minor ||
      b.patch - a.patch ||
      b.version.localeCompare(a.version),
  );
  return parsed[0]?.version ?? "";
}

export async function latestObservedVersion(env: Env, surface: ClientSurfaceName): Promise<string> {
  const table = telemetryTableNames(surface).pings;
  // Require independent installations and use pings as the sole source of
  // release truth. A single synthetic diagnostic must never promote v9.9.9 (or
  // a prerelease) to "latest" for every report group.
  const sql = `SELECT version FROM ${table}
    WHERE date >= date('now', '-29 day') AND version <> ''
    GROUP BY version HAVING COUNT(DISTINCT install_id) >= 2`;
  const rows = await env.DB.prepare(sql).all<{ version: string }>();
  return newestReleaseVersion(rows.results.map((r) => r.version));
}

export type OverviewCounts = {
  latestAdoptionPct: number | null;
  openReports: number;
  newLatestReports: number;
  regressedReports: number;
  criticalOpenReports: number;
};

export async function latestAdoptionPct(env: Env, latestVersion: string, days: 7 | 30, surface: ClientSurfaceName): Promise<number | null> {
  if (!latestVersion) return null;
  const table = telemetryTableNames(surface).pings;
  const row = await env.DB.prepare(
    `SELECT
      COUNT(DISTINCT install_id) AS total_installs,
      COUNT(DISTINCT CASE WHEN version = ?1 THEN install_id END) AS latest_installs
    FROM ${table} WHERE date >= date('now', '${currentWindowSince(days)}')`,
  )
    .bind(latestVersion)
    .first<{ total_installs: number; latest_installs: number }>();
  const total = Number(row?.total_installs ?? 0);
  if (!total) return null;
  return (Number(row?.latest_installs ?? 0) / total) * 100;
}

export async function diagnosticOverview(env: Env, latestVersion: string, days: 7 | 30, surface: ClientSurfaceName): Promise<OverviewCounts> {
  if (surface === "cli") {
    return {
      latestAdoptionPct: await latestAdoptionPct(env, latestVersion, days, surface),
      openReports: 0,
      newLatestReports: 0,
      regressedReports: 0,
      criticalOpenReports: 0,
    };
  }
  // Keep the overview's red state aligned with the effective severity used by
  // the diagnostics list. Historical rows retain their stored severity, so
  // known browser notices and development builds must be discounted here too.
  const criticalActionable = `(severity = 'critical' OR (
    severity = 'high'
    AND kind <> 'performance'
    AND NOT ${developmentGroupSQL}
    AND title <> '[window.error] Script error.'
    AND title NOT LIKE '%ResizeObserver loop %'
    AND title NOT LIKE '%Minified React error #520%'
    AND title NOT LIKE '%additional File object is not a file on the disk%'
  ))`;
  const diagnosticCounts = latestVersion
    ? env.DB.prepare(
        `SELECT
          SUM(CASE WHEN status = 'open' THEN 1 ELSE 0 END) AS open_reports,
          SUM(CASE WHEN first_version = ?1 THEN 1 ELSE 0 END) AS new_latest_reports,
          SUM(CASE WHEN regressed_at <> '' THEN 1 ELSE 0 END) AS regressed_reports,
          SUM(CASE WHEN status = 'open' AND ${criticalActionable} THEN 1 ELSE 0 END) AS critical_open_reports
        FROM groups WHERE ${diagnosticWindowWhere(days)}`,
      )
        .bind(latestVersion)
        .first<{ open_reports: number; new_latest_reports: number; regressed_reports: number; critical_open_reports: number }>()
    : env.DB.prepare(
        `SELECT
          SUM(CASE WHEN status = 'open' THEN 1 ELSE 0 END) AS open_reports,
          0 AS new_latest_reports,
          SUM(CASE WHEN regressed_at <> '' THEN 1 ELSE 0 END) AS regressed_reports,
          SUM(CASE WHEN status = 'open' AND ${criticalActionable} THEN 1 ELSE 0 END) AS critical_open_reports
        FROM groups WHERE ${diagnosticWindowWhere(days)}`,
      ).first<{ open_reports: number; new_latest_reports: number; regressed_reports: number; critical_open_reports: number }>();
  const [row, adoptionPct] = await Promise.all([
    diagnosticCounts,
    latestAdoptionPct(env, latestVersion, days, surface),
  ]);
  return {
    latestAdoptionPct: adoptionPct,
    openReports: Number(row?.open_reports ?? 0),
    newLatestReports: Number(row?.new_latest_reports ?? 0),
    regressedReports: Number(row?.regressed_reports ?? 0),
    criticalOpenReports: Number(row?.critical_open_reports ?? 0),
  };
}

function previousWindowSince(days: 7 | 30): string {
  return `-${days * 2 - 1} day`;
}

function previousWindowUntil(days: 7 | 30): string {
  return currentWindowSince(days);
}

export async function metricRows(env: Env, days: 7 | 30, surface: ClientSurfaceName, previous = false): Promise<{ signal: string; bucket: string; total: number }[]> {
  const where = previous
    ? `date >= date('now', '${previousWindowSince(days)}') AND date < date('now', '${previousWindowUntil(days)}')`
    : `date >= date('now', '${currentWindowSince(days)}')`;
  const table = telemetryTableNames(surface).metrics;
  const rows = await env.DB.prepare(
    `SELECT signal, bucket, SUM(count) AS total FROM ${table} WHERE ${where} GROUP BY signal, bucket ORDER BY signal, total DESC`,
  ).all<{ signal: string; bucket: string; total: number }>();
  return rows.results;
}

export type Bar = { label: string; users: number };
export type MetricTotals = { signal: string; bucket: string; total: number }[];
