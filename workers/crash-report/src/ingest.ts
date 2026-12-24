// The three public ingest endpoints. Each rate-limits by client ip, validates
// its payload, and writes in one D1 batch, so a full database fails as a
// retryable 503 rather than as a partial write.
import type { Env } from "./env";
import { Report } from "./report_schema";
import { reportAggregateStatements } from "./diagnostics_v2";
import { ensureCLITelemetrySchema, Metrics, Ping, telemetryTableNames } from "./telemetry_schema";
import {
  basenameOnly,
  crashTitle,
  hasStructuredCrashFields,
  isDevelopmentReport,
  namespaceReportFingerprint,
  nativeWebRuntimeFingerprintBasis,
  normalizeForFingerprint,
  normalizedWebRuntime,
  scrubSensitiveText,
  severityForReport,
} from "./report_classify";

const MAX_BODY_BYTES = 96 * 1024;
const LATEST_SAMPLES_PER_GROUP = 5;

async function sha256Hex(s: string): Promise<string> {
  const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(s));
  return [...new Uint8Array(digest)].map((b) => b.toString(16).padStart(2, "0")).join("");
}

async function readJSON(request: Request): Promise<unknown | Response> {
  const length = Number(request.headers.get("content-length") ?? "0");
  if (!length || length > MAX_BODY_BYTES) return new Response("payload too large", { status: 413 });
  try {
    return JSON.parse(await request.text());
  } catch {
    return new Response("bad request", { status: 400 });
  }
}

// Ingest writes fail together when the database is unhealthy (e.g. the D1
// size cap: every INSERT throws while reads stay fine). Surface that as a
// deliberate 503 with a loud log instead of an opaque worker exception, so
// `wrangler tail` / observability show the root cause and clients see a
// retryable status.
function storageUnavailable(op: string, err: unknown): Response {
  console.error(`${op}: D1 write failed`, err);
  return new Response("storage unavailable", { status: 503 });
}

export async function handleReport(request: Request, env: Env): Promise<Response> {
  const ip = request.headers.get("cf-connecting-ip") ?? "unknown";
  const { success } = await env.RATE_LIMITER.limit({ key: ip });
  if (!success) return new Response("rate limited", { status: 429 });

  const raw = await readJSON(request);
  if (raw instanceof Response) return raw;
  const parsed = Report.safeParse(raw);
  if (!parsed.success) return new Response("bad request", { status: 400 });
  const r = parsed.data;
  const message = scrubSensitiveText(r.message);
  const errorMessage = scrubSensitiveText(r.errorMessage ?? "");
  const stack = scrubSensitiveText(r.stack ?? "");
  const componentStack = scrubSensitiveText(r.componentStack ?? "");
  const topFrame = scrubSensitiveText(r.topFrame ?? "");
  const fingerprintHint = scrubSensitiveText(r.fingerprintHint ?? "");
  const view = scrubSensitiveText(r.view ?? "");
  const breadcrumbs = (r.breadcrumbs ?? []).map((b) => ({
    ...b,
    msg: b.msg ? scrubSensitiveText(b.msg) : b.msg,
  }));
  const webRuntime = normalizedWebRuntime(r);
  const webview2 = r.webview2
    ? {
        ...r.webview2,
        processDescription: scrubSensitiveText(r.webview2.processDescription ?? "").slice(0, 255),
        failureSourceModule: basenameOnly(r.webview2.failureSourceModule),
      }
    : undefined;

  const fingerprintBasis = (r.source === "web.runtime.native" || r.source === "webview2.process.native") && webRuntime
    ? nativeWebRuntimeFingerprintBasis(webRuntime)
    : hasStructuredCrashFields(r)
      ? normalizeForFingerprint({
        kind: r.kind,
        message,
        source: r.source,
        label: r.label,
        errorType: r.errorType,
        errorMessage,
        topFrame,
        fingerprintHint,
        })
      : normalizeForFingerprint(r.kind, message);
  const now = new Date().toISOString();
  const title = crashTitle(message);
  const source = r.source ?? "legacy";
  const label = r.label ?? "";
  const errorType = r.errorType ?? "";
  const buildCommit = r.buildCommit ?? "";
  const channel = r.channel ?? "";
  const severityInput = {
    kind: r.kind,
    version: r.version,
    source,
    label,
    errorType,
    errorMessage,
    topFrame,
    channel,
    recovery: webRuntime?.recovery,
  };
  const development = isDevelopmentReport(severityInput);
  const fingerprint = namespaceReportFingerprint(await sha256Hex(fingerprintBasis), development);
  const severity = severityForReport(severityInput);
  try {
    const prior = await env.DB.prepare("SELECT status FROM groups WHERE fingerprint = ?1")
      .bind(fingerprint)
      .first<{ status: string }>();
    const regressedAt = prior?.status === "resolved" ? now : "";

    const groupWrite = env.DB.prepare(
      `INSERT INTO groups (
         fingerprint, kind, count, first_seen, last_seen, first_version, last_version,
         status, title, source, label, error_type, top_frame, severity,
         last_os, last_arch, last_build_commit, last_channel, last_sample_at, regressed_at
       )
       VALUES (?1, ?2, 1, ?3, ?3, ?4, ?4, 'open', ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?3, ?15)
       ON CONFLICT (fingerprint) DO UPDATE SET
         kind = CASE
           WHEN severity = 'critical' THEN kind
           WHEN (CASE ?10 WHEN 'critical' THEN 4 WHEN 'high' THEN 3 WHEN 'medium' THEN 2 ELSE 1 END) >
                (CASE severity WHEN 'critical' THEN 4 WHEN 'high' THEN 3 WHEN 'medium' THEN 2 ELSE 1 END)
             THEN ?2 ELSE kind END,
         count = count + 1,
         last_seen = ?3,
         last_version = ?4,
         title = ?5,
         source = ?6,
         label = ?7,
         error_type = ?8,
         top_frame = ?9,
         severity = CASE
           WHEN severity = 'critical' THEN severity
           WHEN (CASE ?10 WHEN 'critical' THEN 4 WHEN 'high' THEN 3 WHEN 'medium' THEN 2 ELSE 1 END) >
                (CASE severity WHEN 'critical' THEN 4 WHEN 'high' THEN 3 WHEN 'medium' THEN 2 ELSE 1 END)
             THEN ?10 ELSE severity END,
         last_os = ?11,
         last_arch = ?12,
         last_build_commit = ?13,
         last_channel = ?14,
         last_sample_at = ?3,
         status = CASE WHEN status = 'resolved' THEN 'open' ELSE status END,
         regressed_at = CASE WHEN status = 'resolved' THEN ?3 ELSE regressed_at END`,
    )
      .bind(fingerprint, r.kind, now, r.version, title, source, label, errorType, topFrame, severity, r.os, r.arch, buildCommit, channel, regressedAt);

    const sampleWrite = env.DB.prepare(
      `INSERT INTO reports (
         fingerprint, kind, version, os, arch, message, device, created_at,
         source, label, error_type, error_message, top_frame, build_commit, channel,
         language, view, breadcrumbs, component_stack, stack, occurred_at, webview2, web_runtime
       )
       VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23)`,
    )
      .bind(
        fingerprint,
        r.kind,
        r.version,
        r.os,
        r.arch,
        message,
        JSON.stringify(r.device ?? {}),
        now,
        source,
        label,
        errorType,
        errorMessage,
        topFrame,
        buildCommit,
        channel,
        r.language ?? "",
        view,
        JSON.stringify(breadcrumbs),
        componentStack,
        stack,
        r.occurredAt ?? "",
        webview2 ? JSON.stringify(webview2) : "",
        webRuntime ? JSON.stringify(webRuntime) : "",
      );

    const pruneSamples = env.DB.prepare(
      `DELETE FROM reports
       WHERE fingerprint = ?1
         AND id NOT IN (
           SELECT id FROM (SELECT id FROM reports WHERE fingerprint = ?1 ORDER BY id ASC LIMIT 1)
           UNION
           SELECT id FROM (SELECT id FROM reports WHERE fingerprint = ?1 ORDER BY id DESC LIMIT ?2)
         )`,
    ).bind(fingerprint, LATEST_SAMPLES_PER_GROUP);

    await env.DB.batch([
      groupWrite,
      sampleWrite,
      ...reportAggregateStatements(env.DB, r, fingerprint, channel, webRuntime),
      pruneSamples,
    ]);
  } catch (err) {
    return storageUnavailable("report", err);
  }

  return new Response("ok", { status: 202 });
}

export async function handlePing(request: Request, env: Env): Promise<Response> {
  const ip = request.headers.get("cf-connecting-ip") ?? "unknown";
  const { success } = await env.PING_LIMITER.limit({ key: ip });
  if (!success) return new Response("rate limited", { status: 429 });

  const raw = await readJSON(request);
  if (raw instanceof Response) return raw;
  const parsed = Ping.safeParse(raw);
  if (!parsed.success) return new Response("bad request", { status: 400 });
  const p = parsed.data;
  const tables = telemetryTableNames(p.surface);

  try {
    if (p.surface === "cli") await ensureCLITelemetrySchema(env);
    await env.DB.prepare(
      `INSERT INTO ${tables.pings} (
         date, install_id, version, os, arch, os_version, os_build, os_revision, channel,
         distro_id, distro_version, kernel_version, session_type, runtime_engine, runtime_version, gpu_mode, opens
       )
       VALUES (date('now'), ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, 1)
       ON CONFLICT (date, install_id) DO UPDATE SET
         opens = opens + 1, version = ?2, os_version = ?5, os_build = ?6, os_revision = ?7,
         channel = ?8, distro_id = ?9, distro_version = ?10, kernel_version = ?11,
         session_type = ?12, runtime_engine = ?13, runtime_version = ?14, gpu_mode = ?15`,
    )
      .bind(
        p.installId, p.version, p.os, p.arch, p.osVersion ?? "", p.osBuild ?? 0, p.osRevision ?? 0,
        p.channel ?? "", p.distroId ?? "", p.distroVersion ?? "", p.kernelVersion ?? "",
        p.sessionType ?? "", p.runtimeEngine ?? "", p.runtimeVersion ?? "", p.gpuMode ?? "",
      )
      .run();
  } catch (err) {
    return storageUnavailable("ping", err);
  }

  return new Response("ok", { status: 202 });
}

export async function handleMetrics(request: Request, env: Env): Promise<Response> {
  const ip = request.headers.get("cf-connecting-ip") ?? "unknown";
  const { success } = await env.METRICS_LIMITER.limit({ key: ip });
  if (!success) return new Response("rate limited", { status: 429 });

  const raw = await readJSON(request);
  if (raw instanceof Response) return raw;
  const parsed = Metrics.safeParse(raw);
  if (!parsed.success) return new Response("bad request", { status: 400 });
  const m = parsed.data;
  if (m.counters.length === 0) return new Response("ok", { status: 202 });
  const tables = telemetryTableNames(m.surface);

  try {
    if (m.surface === "cli") await ensureCLITelemetrySchema(env);
    const upsert = env.DB.prepare(
      `INSERT INTO ${tables.metrics} (date, version, os, signal, bucket, count)
       VALUES (date('now'), ?1, ?2, ?3, ?4, ?5)
       ON CONFLICT (date, version, os, signal, bucket) DO UPDATE SET
         count = count + ?5`,
    );
    await env.DB.batch(m.counters.map((c) => upsert.bind(m.version, m.os, c.signal, c.bucket, c.count)));
  } catch (err) {
    return storageUnavailable("metrics", err);
  }
  return new Response("ok", { status: 202 });
}
