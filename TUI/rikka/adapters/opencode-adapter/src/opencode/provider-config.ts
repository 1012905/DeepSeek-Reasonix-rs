import type {
  IntegrationInfo,
  ModelInfo,
  ProviderInfo,
} from "@opencode/client";
import type {
  ManageModelSpec,
  ProviderSpec,
} from "../protocol/index.js";
import type { ConfigDocument, ConfigEdit, ConfigView } from "./config-store.js";
import { isWritableDocument } from "./config-store.js";
import { packageForProtocol, protocolOfPackage } from "./protocols.js";

export class ManageError extends Error {}

export interface ConfigModelInfo {
  modelID?: string;
  name?: string;
  disabled?: boolean;
  limit?: { context?: number; input?: number; output?: number };
  capabilities?: { input?: string[] };
  [key: string]: unknown;
}

export interface ConfigProviderInfo {
  canonical?: string;
  name?: string;
  env?: string[];
  package?: string;
  settings?: Record<string, unknown>;
  headers?: Record<string, string>;
  models?: Record<string, ConfigModelInfo>;
  [key: string]: unknown;
}

export interface ProviderLayer {
  document: ConfigDocument;
  info: ConfigProviderInfo;
}

export interface MergedModel {
  id: string;
  name?: string;
  limit: { context?: number; output?: number };
  input?: string[];
  disabled: boolean;
}

export interface MergedProvider {
  id: string;
  layers: ProviderLayer[];
  owner?: ProviderLayer;
  name?: string;
  package?: string;
  baseURL?: string;
  headers: Record<string, string>;
  env: string[];
  models: Map<string, MergedModel>;
}

export interface ProviderEntry {
  spec: ProviderSpec;
  merged: MergedProvider;
  /** owner 是最后一个定义该供应商的文档；只读时保存/删除拒绝 */
  owner?: ConfigDocument;
}

export interface ProviderSnapshot {
  entries: ProviderEntry[];
  byId: Map<string, ProviderEntry>;
  systemDirectory: string;
}

export interface SnapshotInput {
  view: ConfigView;
  providers: ProviderInfo[];
  models: ModelInfo[];
  integrations: IntegrationInfo[];
}

interface ModelRef {
  providerID: string;
  id: string;
}

function configuredModel(view: ConfigView): ModelRef | undefined {
  const document = [...view.documents]
    .reverse()
    .find((entry) => entry.info.model !== undefined);
  const value = document?.info.model;
  if (value === undefined) return undefined;
  if (typeof value === "string") {
    const slash = value.indexOf("/");
    if (slash <= 0 || slash === value.length - 1) return undefined;
    return { providerID: value.slice(0, slash), id: value.slice(slash + 1) };
  }
  return { providerID: value.providerID, id: value.model };
}

function layersOf(view: ConfigView): Map<string, ProviderLayer[]> {
  const result = new Map<string, ProviderLayer[]>();
  for (const document of view.documents) {
    const providers = document.info.providers as Record<string, ConfigProviderInfo> | undefined;
    if (providers === undefined) continue;
    for (const [id, info] of Object.entries(providers)) {
      if (info === null || typeof info !== "object") continue;
      const layers = result.get(id) ?? [];
      layers.push({ document, info });
      result.set(id, layers);
    }
  }
  return result;
}

function mergeProvider(id: string, layers: ProviderLayer[]): MergedProvider {
  let name: string | undefined;
  let packageName: string | undefined;
  let baseURL: string | undefined;
  const headers = new Map<string, { key: string; value: string }>();
  const env: string[] = [];
  const models = new Map<string, MergedModel>();

  for (const layer of layers) {
    const info = layer.info;
    if (typeof info.name === "string" && info.name.length > 0) name = info.name;
    if (typeof info.package === "string") packageName = info.package;
    const settings = info.settings;
    if (settings !== undefined && typeof settings.baseURL === "string") baseURL = settings.baseURL;
    for (const [key, value] of Object.entries(info.headers ?? {})) {
      if (typeof value !== "string") continue;
      headers.set(key.toLowerCase(), { key, value });
    }
    for (const entry of info.env ?? []) {
      if (typeof entry === "string" && !env.includes(entry)) env.push(entry);
    }
    for (const [modelID, config] of Object.entries(info.models ?? {})) {
      if (config === null || typeof config !== "object") continue;
      const model = models.get(modelID) ?? { id: modelID, limit: {}, disabled: false };
      if (typeof config.name === "string" && config.name.length > 0) model.name = config.name;
      if (typeof config.limit?.context === "number") model.limit.context = config.limit.context;
      if (typeof config.limit?.output === "number") model.limit.output = config.limit.output;
      if (Array.isArray(config.capabilities?.input)) model.input = [...config.capabilities.input];
      if (typeof config.disabled === "boolean") model.disabled = config.disabled;
      models.set(modelID, model);
    }
  }

  return {
    id,
    layers,
    owner: layers.at(-1),
    name,
    package: packageName,
    baseURL,
    headers: Object.fromEntries([...headers.values()].map((item) => [item.key, item.value])),
    env,
    models,
  };
}

function runtimeProvider(
  runtime: ProviderInfo[],
  id: string,
): ProviderInfo | undefined {
  return runtime.find((item) => item.id === id);
}

function runtimeModel(
  models: ModelInfo[],
  providerID: string,
  id: string,
): ModelInfo | undefined {
  return models.find(
    (item) => item.providerID === providerID && item.id === id && item.enabled,
  );
}

function positive(value: number | undefined): number | undefined {
  return value !== undefined && value > 0 ? value : undefined;
}

function modelSpec(
  providerID: string,
  model: MergedModel,
  runtime: ModelInfo | undefined,
  defaultModel: ModelRef | undefined,
): ManageModelSpec {
  const context = positive(runtime?.limit?.context) ?? positive(model.limit.context);
  const output = positive(runtime?.limit?.output) ?? positive(model.limit.output);
  const input = runtime?.capabilities?.input ?? model.input ?? ["text"];
  const spec: ManageModelSpec = {
    id: model.id,
    label: runtime?.name || model.name || model.id,
    provider: providerID,
    is_default:
      defaultModel?.providerID === providerID && defaultModel.id === model.id,
    input: [...input],
  };
  if (context !== undefined) spec.context_window = context;
  if (output !== undefined) spec.max_output_tokens = output;
  return spec;
}

function providerSpec(
  id: string,
  merged: MergedProvider,
  runtime: ProviderInfo | undefined,
  models: ModelInfo[],
  integrations: IntegrationInfo[],
  defaultModel: ModelRef | undefined,
  view: ConfigView,
): ProviderSpec {
  const owner = merged.owner?.document;
  const editable = owner !== undefined && isWritableDocument(owner, view.systemDirectory);
  // 任一层只读都不允许整条删除，否则删掉可写覆盖后会露出下层定义
  const removable =
    editable &&
    merged.layers.every(
      (layer) =>
        layer.document.path !== undefined &&
        isWritableDocument(layer.document, view.systemDirectory),
    );
  const settings = runtime?.settings as Record<string, unknown> | undefined;
  const runtimeBaseURL =
    settings !== undefined && typeof settings.baseURL === "string"
      ? settings.baseURL
      : undefined;
  const integrationID = runtime?.integrationID ?? id;
  const integration = integrations.find((item) => item.id === integrationID);
  const headers =
    runtime?.headers !== undefined && Object.keys(runtime.headers).length > 0
      ? { ...runtime.headers }
      : merged.headers;
  const providerModels: ManageModelSpec[] = [];
  for (const model of merged.models.values()) {
    if (model.disabled) continue;
    providerModels.push(
      modelSpec(id, model, runtimeModel(models, id, model.id), defaultModel),
    );
  }
  const spec: ProviderSpec = {
    id,
    label: merged.name || runtime?.name || id,
    headers,
    has_key: (integration?.connections.length ?? 0) > 0,
    editable,
    removable,
    models: providerModels,
  };
  const protocol = protocolOfPackage(runtime?.package ?? merged.package);
  if (protocol !== undefined) spec.protocol = protocol;
  const baseURL = runtimeBaseURL ?? merged.baseURL;
  if (baseURL !== undefined && baseURL.length > 0) spec.base_url = baseURL;
  return spec;
}

export function buildProviderSnapshot(input: SnapshotInput): ProviderSnapshot {
  const defaultModel = configuredModel(input.view);
  const entries: ProviderEntry[] = [];
  const byId = new Map<string, ProviderEntry>();
  for (const [id, layers] of layersOf(input.view)) {
    const merged = mergeProvider(id, layers);
    const runtime = runtimeProvider(input.providers, id);
    const spec = providerSpec(
      id,
      merged,
      runtime,
      input.models,
      input.integrations,
      defaultModel,
      input.view,
    );
    const entry: ProviderEntry = { spec, merged };
    if (merged.owner !== undefined) entry.owner = merged.owner.document;
    entries.push(entry);
    byId.set(id, entry);
  }
  return { entries, byId, systemDirectory: input.view.systemDirectory };
}

export function writableOwner(entry: ProviderEntry): string {
  if (!entry.spec.editable) {
    throw new ManageError(`provider \`${entry.spec.id}\` is defined outside a writable config file`);
  }
  const file = entry.owner?.path;
  if (file === undefined) {
    throw new ManageError(`provider \`${entry.spec.id}\` is defined outside a writable config file`);
  }
  return file;
}

function normalizedHeaders(
  headers: Record<string, string> | undefined,
): Map<string, { key: string; value: string }> {
  const result = new Map<string, { key: string; value: string }>();
  for (const [key, value] of Object.entries(headers ?? {})) {
    if (typeof value === "string") result.set(key.toLowerCase(), { key, value });
  }
  return result;
}

function modelConfig(
  spec: ManageModelSpec,
  newModel: boolean,
): Record<string, unknown> {
  const value: Record<string, unknown> = {};
  if (spec.label !== undefined && spec.label.length > 0 && spec.label !== spec.id) {
    value.name = spec.label;
  }
  const limit: Record<string, number> = {};
  if (positive(spec.context_window) !== undefined) limit.context = spec.context_window!;
  if (positive(spec.max_output_tokens) !== undefined) limit.output = spec.max_output_tokens!;
  if (Object.keys(limit).length > 0) value.limit = limit;
  const input = spec.input ?? ["text"];
  if (newModel || input.length > 0) value.capabilities = { input };
  return value;
}

function sameInput(
  left: string[] | undefined,
  right: string[] | undefined,
): boolean {
  const a = new Set(left ?? ["text"]);
  const b = new Set(right ?? ["text"]);
  if (a.size !== b.size) return false;
  for (const item of a) if (!b.has(item)) return false;
  return true;
}

function providerEdits(
  previous: ProviderSpec,
  draft: ProviderSpec,
): ConfigEdit[] {
  const edits: ConfigEdit[] = [];
  const base: (string | number)[] = ["providers", previous.id];
  const previousLabel = previous.label ?? previous.id;
  const nextLabel = draft.label ?? "";
  if (nextLabel !== previousLabel) {
    edits.push({
      path: [...base, "name"],
      value: nextLabel.length > 0 ? nextLabel : undefined,
    });
  }

  const previousBaseURL = previous.base_url?.trim() ?? "";
  const nextBaseURL = draft.base_url?.trim() ?? "";
  if (nextBaseURL !== previousBaseURL) {
    edits.push({
      path: [...base, "settings", "baseURL"],
      value: nextBaseURL.length > 0 ? nextBaseURL : undefined,
    });
  }

  const previousHeaders = normalizedHeaders(previous.headers);
  const nextHeaders = normalizedHeaders(draft.headers);
  for (const [key, item] of nextHeaders) {
    const before = previousHeaders.get(key);
    if (before === undefined || before.value !== item.value) {
      edits.push({ path: [...base, "headers", item.key], value: item.value });
    }
  }
  for (const [key, item] of previousHeaders) {
    if (!nextHeaders.has(key)) {
      edits.push({ path: [...base, "headers", item.key], value: undefined });
    }
  }

  if ((draft.protocol ?? "") !== (previous.protocol ?? "")) {
    const packageName = packageForProtocol(draft.protocol);
    if (packageName !== undefined) {
      edits.push({ path: [...base, "package"], value: packageName });
    }
  }

  const previousModels = new Map(previous.models.map((model) => [model.id, model]));
  for (const model of draft.models) {
    const before = previousModels.get(model.id);
    if (before === undefined) {
      edits.push({
        path: [...base, "models", model.id],
        value: modelConfig(model, true),
      });
      continue;
    }
    if ((model.label ?? "") !== (before.label ?? "")) {
      edits.push({
        path: [...base, "models", model.id, "name"],
        value: model.label && model.label.length > 0 ? model.label : undefined,
      });
    }
    if (positive(model.context_window) !== positive(before.context_window)) {
      edits.push({
        path: [...base, "models", model.id, "limit", "context"],
        value: positive(model.context_window),
      });
    }
    if (positive(model.max_output_tokens) !== positive(before.max_output_tokens)) {
      edits.push({
        path: [...base, "models", model.id, "limit", "output"],
        value: positive(model.max_output_tokens),
      });
    }
    if (!sameInput(model.input, before.input)) {
      edits.push({
        path: [...base, "models", model.id, "capabilities", "input"],
        value: model.input ?? ["text"],
      });
    }
  }
  return edits;
}


export interface ProviderSavePlan {
  file: string;
  edits: ConfigEdit[];
  created: boolean;
}

export function planProviderSave(
  snapshot: ProviderSnapshot,
  draft: ProviderSpec,
  globalFile: string,
): ProviderSavePlan {
  const existing = snapshot.byId.get(draft.id);
  if (existing === undefined) {
    const value: Record<string, unknown> = {};
    if (draft.label !== undefined && draft.label.length > 0) value.name = draft.label;
    const packageName = packageForProtocol(draft.protocol ?? "openai-compatible");
    if (packageName !== undefined) value.package = packageName;
    if (draft.base_url !== undefined && draft.base_url.trim().length > 0) {
      value.settings = { baseURL: draft.base_url.trim() };
    }
    const headers = normalizedHeaders(draft.headers);
    if (headers.size > 0) {
      value.headers = Object.fromEntries([...headers.values()].map((item) => [item.key, item.value]));
    }
    if (draft.models.length > 0) {
      const models: Record<string, unknown> = {};
      for (const model of draft.models) models[model.id] = modelConfig(model, true);
      value.models = models;
    }
    return {
      file: globalFile,
      edits: [{ path: ["providers", draft.id], value }],
      created: true,
    };
  }
  const file = writableOwner(existing);
  return {
    file,
    edits: providerEdits(existing.spec, draft),
    created: false,
  };
}

export interface ProviderRemovePlan {
  files: Array<{ file: string; edits: ConfigEdit[] }>;
}

export function planProviderRemove(
  snapshot: ProviderSnapshot,
  id: string,
): ProviderRemovePlan {
  const entry = snapshot.byId.get(id);
  if (entry === undefined) throw new ManageError(`provider \`${id}\` is not configured`);
  if (!entry.spec.removable || entry.owner?.path === undefined) {
    throw new ManageError(`provider \`${id}\` is managed by a read-only config`);
  }
  const files = new Map<string, ConfigEdit[]>();
  for (const layer of entry.merged.layers) {
    const file = layer.document.path;
    if (file === undefined || !isWritableDocument(layer.document, snapshot.systemDirectory)) {
      continue;
    }
    files.set(file, [{ path: ["providers", id], value: undefined }]);
  }
  if (files.size === 0) {
    throw new ManageError(`provider \`${id}\` is managed by a read-only config`);
  }
  return { files: [...files.entries()].map(([file, edits]) => ({ file, edits })) };
}
