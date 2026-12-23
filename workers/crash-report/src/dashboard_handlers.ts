// The stats modules and the per-group triage page. Each handler renders one
// page and runs only the queries that page shows.
import type { Env } from "./env";
import { html, redirect } from "./shell";
import { renderStats, type StatsModule } from "./stats";
import { renderGroup, type Group } from "./group";
import { logAction, sameOrigin, type User } from "./auth";
import {
  crashGroups,
  currentWindowSince,
  diagnosticFacets as loadDiagnosticFacets,
  diagnosticWindowWhere,
  effectiveGroupSeverity,
  groupDiagnosticSummary,
  type DiagnosticFacets,
} from "./diagnostics_v2";
import { statsFilters } from "./stats_filters";
import { ensureCLITelemetrySchema, telemetryTableNames } from "./telemetry_schema";
import {
  diagnosticOverview,
  formObject,
  GroupAction,
  latestObservedVersion,
  metricRows,
  type Bar,
  type MetricTotals,
  type OverviewCounts,
} from "./dashboard_queries";

// Each stats module renders only its own section, so a page load queries only
// what that section shows.
export async function handleStats(request: Request, env: Env, user: User, activeModule: StatsModule): Promise<Response> {
  const url = new URL(request.url);
  const filters = statsFilters(url);
  const days = filters.windowDays;
  const since = currentWindowSince(days);
  const surface = activeModule === "diagnostics" ? "desktop" : filters.surface;
  if (activeModule === "diagnostics") filters.surface = "desktop";
  if (surface === "cli") await ensureCLITelemetrySchema(env);
  const pingsTable = telemetryTableNames(surface).pings;
  const bars = (sql: string) => env.DB.prepare(sql).all<Bar>().then((r) => r.results);
  const pingVersions = () =>
    bars(`SELECT version AS label, COUNT(DISTINCT install_id) AS users FROM ${pingsTable} WHERE date >= date('now', '${since}') GROUP BY label ORDER BY users DESC LIMIT 15`);
  const pingPlatforms = () =>
    bars(`SELECT os || ' ' || arch AS label, COUNT(DISTINCT install_id) AS users FROM ${pingsTable} WHERE date >= date('now', '${since}') GROUP BY label ORDER BY users DESC`);

  let daily: { date: string; users: number; opens: number }[] = [];
  let versions: Bar[] = [];
  let platforms: Bar[] = [];
  let crashes: Awaited<ReturnType<typeof crashGroups>>["results"] = [];
  let metrics: MetricTotals = [];
  let previousMetrics: MetricTotals = [];
  let sources: Bar[] = [];
  let diagnosticFacets: DiagnosticFacets = {
    versions: [], platforms: [],
    osBuilds: [], osRevisions: [], distros: [], distroVersions: [], kernels: [], sessions: [],
    architectures: [], channels: [], runtimes: [], runtimeEngines: [],
    failureKinds: [], failureReasons: [], exitCodes: [], recoveries: [], gpuStates: [],
  };
  let installationLinkedSince = "";
  let overview: OverviewCounts = {
    latestAdoptionPct: null,
    openReports: 0,
    newLatestReports: 0,
    regressedReports: 0,
    criticalOpenReports: 0,
  };
  let latestVersion = "";

  if (activeModule === "usage") {
    latestVersion = await latestObservedVersion(env, surface);
    const [dailyR, versionsR, platformsR, metricsR, overviewR] = await Promise.all([
      env.DB.prepare(
        `SELECT date, COUNT(*) AS users, SUM(opens) AS opens FROM ${pingsTable} WHERE date >= date('now', '${since}') GROUP BY date`,
      ).all<{ date: string; users: number; opens: number }>(),
      pingVersions(),
      pingPlatforms(),
      metricRows(env, days, surface),
      diagnosticOverview(env, latestVersion, days, surface),
    ]);
    daily = dailyR.results;
    versions = versionsR;
    platforms = platformsR;
    metrics = metricsR;
    overview = overviewR;
  } else if (activeModule === "diagnostics") {
    latestVersion = await latestObservedVersion(env, "desktop");
    const [crashesR, sourcesR, facets, linkedSince] = await Promise.all([
      crashGroups(env, filters, latestVersion),
      bars(`SELECT source AS label, COUNT(*) AS users FROM groups WHERE ${diagnosticWindowWhere(days)} GROUP BY source ORDER BY users DESC`),
      loadDiagnosticFacets(env, days),
      env.DB.prepare("SELECT value FROM diagnostics_meta WHERE key = 'installation_linked_since'").first<{ value: string }>(),
    ]);
    crashes = crashesR.results;
    sources = sourcesR;
    versions = facets.versions;
    platforms = facets.platforms;
    diagnosticFacets = facets;
    installationLinkedSince = linkedSince?.value ?? "";
  } else if (activeModule === "preferences") {
    metrics = await metricRows(env, days, surface);
  } else {
    const [metricsR, previousMetricsR] = await Promise.all([
      metricRows(env, days, surface),
      metricRows(env, days, surface, true),
    ]);
    metrics = metricsR;
    previousMetrics = previousMetricsR;
  }

  return html(
    renderStats(
      { daily, versions, platforms, crashes, metrics, previousMetrics, sources, diagnosticFacets, installationLinkedSince, overview, latestVersion, filters },
      user,
      activeModule,
    ),
  );
}

export async function handleGroup(env: Env, fingerprint: string, user: User): Promise<Response> {
  const group = await env.DB.prepare("SELECT * FROM groups WHERE fingerprint = ?1").bind(fingerprint).first<Group>();
  if (!group) return new Response("not found", { status: 404 });
  group.severity = effectiveGroupSeverity(group);
  const reports = await env.DB.prepare(
    `SELECT version, os, arch, message, device, created_at, source, label, error_type, error_message,
      top_frame, build_commit, channel, language, view, breadcrumbs, component_stack, stack, occurred_at, webview2, web_runtime
     FROM reports WHERE fingerprint = ?1 ORDER BY id DESC`,
  )
    .bind(fingerprint)
    .all<{
      version: string;
      os: string;
      arch: string;
      message: string;
      device: string;
      created_at: string;
      source: string;
      label: string;
      error_type: string;
      error_message: string;
      top_frame: string;
      build_commit: string;
      channel: string;
      language: string;
      view: string;
      breadcrumbs: string;
      component_stack: string;
      stack: string;
      occurred_at: string;
      webview2: string;
      web_runtime: string;
    }>();
  return html(renderGroup(group, reports.results, user, await groupDiagnosticSummary(env, fingerprint)));
}

export async function handleGroupAction(request: Request, env: Env, admin: User, fingerprint: string): Promise<Response> {
  if (!sameOrigin(request)) return new Response("forbidden", { status: 403 });
  const parsed = GroupAction.safeParse(await formObject(request));
  if (!parsed.success) return redirect(`/stats/group/${fingerprint}`);
  const a = parsed.data;

  if (a.action === "delete") {
    await env.DB.batch([
      env.DB.prepare("DELETE FROM reports WHERE fingerprint = ?1").bind(fingerprint),
      env.DB.prepare("DELETE FROM report_daily WHERE fingerprint = ?1").bind(fingerprint),
      env.DB.prepare("DELETE FROM report_installations WHERE fingerprint = ?1").bind(fingerprint),
      env.DB.prepare("DELETE FROM report_event_dimensions WHERE fingerprint = ?1").bind(fingerprint),
      env.DB.prepare("DELETE FROM groups WHERE fingerprint = ?1").bind(fingerprint),
    ]);
    await logAction(env, admin, "delete_group", fingerprint.slice(0, 8));
    return redirect("/stats");
  }
  if (a.action === "status") {
    const status = a.status ?? "open";
    await env.DB.prepare(
      "UPDATE groups SET status = ?1, resolved_at = CASE WHEN ?1 = 'resolved' THEN ?3 ELSE resolved_at END WHERE fingerprint = ?2",
    )
      .bind(status, fingerprint, new Date().toISOString())
      .run();
    await logAction(env, admin, "set_status", fingerprint.slice(0, 8), status);
    return redirect(`/stats/group/${fingerprint}`);
  }
  if (a.action === "resolution") {
    await env.DB.prepare("UPDATE groups SET resolved_in = ?1 WHERE fingerprint = ?2")
      .bind(a.resolvedIn ?? "", fingerprint)
      .run();
    await logAction(env, admin, "set_resolved_in", fingerprint.slice(0, 8), a.resolvedIn ?? "");
    return redirect(`/stats/group/${fingerprint}`);
  }
  if (a.action === "severity") {
    await env.DB.prepare("UPDATE groups SET severity = ?1 WHERE fingerprint = ?2")
      .bind(a.severity ?? "medium", fingerprint)
      .run();
    await logAction(env, admin, "set_severity", fingerprint.slice(0, 8), a.severity ?? "medium");
    return redirect(`/stats/group/${fingerprint}`);
  }
  await env.DB.prepare("UPDATE groups SET note = ?1 WHERE fingerprint = ?2").bind(a.note ?? "", fingerprint).run();
  await logAction(env, admin, "set_note", fingerprint.slice(0, 8));
  return redirect(`/stats/group/${fingerprint}`);
}
