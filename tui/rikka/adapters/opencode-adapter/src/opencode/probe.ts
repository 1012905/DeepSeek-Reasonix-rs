import { protocolOfPackage } from "./protocols.js";

export interface ProbeModel {
  id: string;
  label: string;
  context_window?: number;
  max_output_tokens?: number;
}

export interface ProbeRequest {
  protocol?: string;
  baseUrl: string;
  headers: Record<string, string>;
  key?: string;
}

export interface ProbeResponse {
  protocol: string;
  models: ProbeModel[];
}

const PROBE_TIMEOUT_MS = 8_000;
const PROBE_MAX_BYTES = 2_000_000;

export class ProbeError extends Error {}

function protocolID(protocol: string | undefined): string {
  if (protocol === undefined || protocol.length === 0) return "openai-compatible";
  const known = protocolOfPackage(protocol);
  return known === "openai" || known === "anthropic" || known === "google"
    ? known
    : "openai-compatible";
}

function lowerHeaders(headers: Record<string, string>): Set<string> {
  return new Set(Object.keys(headers).map((key) => key.toLowerCase()));
}

export function probeRequest(
  input: ProbeRequest,
): { url: string; headers: Record<string, string>; protocol: string } {
  const protocol = protocolID(input.protocol);
  const base = input.baseUrl.trim().replace(/\/+$/, "");
  if (base.length === 0) throw new ProbeError("base_url is required");
  if (!/^https?:\/\//i.test(base)) throw new ProbeError("base_url must start with http:// or https://");
  const headers: Record<string, string> = { ...input.headers };
  const present = lowerHeaders(headers);
  const key = input.key?.trim();
  if (protocol === "anthropic" && !present.has("anthropic-version")) {
    headers["anthropic-version"] = "2023-06-01";
  }
  if (key !== undefined && key.length > 0) {
    if (protocol === "anthropic") {
      if (!present.has("x-api-key")) headers["x-api-key"] = key;
    } else if (protocol === "google") {
      if (!present.has("x-goog-api-key")) headers["x-goog-api-key"] = key;
    } else if (!present.has("authorization")) {
      headers.Authorization = `Bearer ${key}`;
    }
  }
  return { url: `${base}/models`, headers, protocol };
}

function record(value: unknown): Record<string, unknown> | undefined {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : undefined;
}

function numberValue(value: unknown): number | undefined {
  if (typeof value !== "number" || !Number.isFinite(value) || value <= 0) return undefined;
  return Math.trunc(value);
}

function idOf(value: unknown): string | undefined {
  if (typeof value === "string" && value.trim().length > 0) return value.trim();
  return undefined;
}

function openAIModels(root: unknown): ProbeModel[] {
  const object = record(root);
  const items = Array.isArray(root)
    ? root
    : Array.isArray(object?.data)
      ? object.data
      : Array.isArray(object?.models)
        ? object.models
        : [];
  const result: ProbeModel[] = [];
  for (const item of items) {
    const entry = record(item);
    if (entry === undefined) continue;
    const id = idOf(entry.id) ?? idOf(entry.name);
    if (id === undefined) continue;
    const top = record(entry.top_provider);
    const model: ProbeModel = {
      id,
      label: idOf(entry.display_name) ?? idOf(entry.name) ?? id,
    };
    const context =
      numberValue(entry.context_length) ??
      numberValue(entry.max_context_length) ??
      numberValue(entry.max_model_len) ??
      numberValue(top?.context_length);
    const output =
      numberValue(entry.max_completion_tokens) ??
      numberValue(entry.max_output_tokens) ??
      numberValue(top?.max_completion_tokens);
    if (context !== undefined) model.context_window = context;
    if (output !== undefined) model.max_output_tokens = output;
    result.push(model);
  }
  return result;
}

function anthropicModels(root: unknown): ProbeModel[] {
  const object = record(root);
  const items = Array.isArray(object?.data) ? object.data : [];
  const result: ProbeModel[] = [];
  for (const item of items) {
    const entry = record(item);
    if (entry === undefined) continue;
    const id = idOf(entry.id);
    if (id === undefined) continue;
    result.push({ id, label: idOf(entry.display_name) ?? id });
  }
  return result;
}

function googleModels(root: unknown): ProbeModel[] {
  const object = record(root);
  const items = Array.isArray(object?.models) ? object.models : [];
  const result: ProbeModel[] = [];
  for (const item of items) {
    const entry = record(item);
    if (entry === undefined) continue;
    const raw = idOf(entry.name);
    if (raw === undefined) continue;
    const id = raw.replace(/^models\//, "");
    const model: ProbeModel = { id, label: idOf(entry.displayName) ?? id };
    const context = numberValue(entry.inputTokenLimit);
    const output = numberValue(entry.outputTokenLimit);
    if (context !== undefined) model.context_window = context;
    if (output !== undefined) model.max_output_tokens = output;
    result.push(model);
  }
  return result;
}

export function parseProbeBody(protocol: string, root: unknown): ProbeModel[] {
  const models =
    protocol === "anthropic"
      ? anthropicModels(root)
      : protocol === "google"
        ? googleModels(root)
        : openAIModels(root);
  const seen = new Set<string>();
  return models.filter((model) => {
    if (seen.has(model.id)) return false;
    seen.add(model.id);
    return true;
  });
}

function snippet(text: string): string {
  return text.replace(/\s+/g, " ").trim().slice(0, 200);
}

/** 流式读取响应体并按解压后的字节数限流，避免大响应整包进内存 */
async function readText(response: Response, url: string): Promise<string> {
  if (response.body === null) return "";
  const reader = response.body.getReader();
  const decoder = new TextDecoder();
  let size = 0;
  let text = "";
  try {
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      size += value.byteLength;
      if (size > PROBE_MAX_BYTES) {
        await reader.cancel().catch(() => undefined);
        throw new ProbeError(`model list from ${url} is too large`);
      }
      text += decoder.decode(value, { stream: true });
    }
    return text + decoder.decode();
  } finally {
    reader.releaseLock();
  }
}

export async function probeEndpoint(
  input: ProbeRequest,
  fetcher: typeof fetch = fetch,
): Promise<ProbeResponse> {
  const request = probeRequest(input);
  let response: Response;
  try {
    response = await fetcher(request.url, {
      method: "GET",
      headers: request.headers,
      // 不跟随重定向：fetch 跨域跳转只剥离 Authorization/Cookie，x-api-key 等自定义头会被原样转发
      redirect: "manual",
      signal: AbortSignal.timeout(PROBE_TIMEOUT_MS),
    });
  } catch (error) {
    if (error instanceof Error && (error.name === "TimeoutError" || error.name === "AbortError")) {
      throw new ProbeError(`model list request timed out after ${PROBE_TIMEOUT_MS / 1000}s`);
    }
    throw new ProbeError(`cannot reach ${request.url}: ${error instanceof Error ? error.message : String(error)}`);
  }
  let text: string;
  try {
    text = await readText(response, request.url);
  } catch (error) {
    if (error instanceof ProbeError) throw error;
    if (error instanceof Error && (error.name === "TimeoutError" || error.name === "AbortError")) {
      throw new ProbeError(`model list request timed out after ${PROBE_TIMEOUT_MS / 1000}s`);
    }
    throw new ProbeError(
      `cannot read model list from ${request.url}: ${error instanceof Error ? error.message : String(error)}`,
    );
  }
  if (!response.ok) {
    throw new ProbeError(
      `model list request failed with ${response.status}${text.length > 0 ? `: ${snippet(text)}` : ""}`,
    );
  }
  let body: unknown;
  try {
    body = JSON.parse(text);
  } catch {
    throw new ProbeError(`model list from ${request.url} is not valid JSON`);
  }
  const models = parseProbeBody(request.protocol, body);
  if (models.length === 0) {
    throw new ProbeError(`model list from ${request.url} did not contain any models`);
  }
  return { protocol: request.protocol, models };
}
