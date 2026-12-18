import type { OpenCodeClient } from "@opencode/client";
import {
  invalidParams,
  type ManageSupport,
  type ModelSupport,
  type ProviderRemoveParams,
  type ProviderProbeParams,
  type ProviderProbeResult,
  type ProviderSaveParams,
  type ProviderSaveResult,
  type ProviderSpec,
  type ProviderSupport,
  type ProvidersListResult,
  type ManageModelSpec,
} from "../protocol/index.js";
import {
  applyConfigEdits,
  globalConfigFile,
  readConfigText,
  readConfigView,
  restoreConfigText,
  samePath,
  serializeConfigWrites,
  waitForConfig,
  writeConfigText,
  type ConfigDocument,
  type ConfigEdit,
  type ConfigView,
  type Location,
} from "./config-store.js";
import {
  buildProviderSnapshot,
  ManageError,
  planProviderRemove,
  planProviderSave,
  type ProviderSnapshot,
} from "./provider-config.js";
import { PROTOCOLS } from "./protocols.js";
import { probeEndpoint, ProbeError } from "./probe.js";

export interface ManageContext {
  client(): Promise<OpenCodeClient>;
  log: (message: string) => void;
}

export interface SnapshotState {
  client: OpenCodeClient;
  location: Location;
  view: ConfigView;
  snapshot: ProviderSnapshot;
}

const MODEL_SUPPORT: ModelSupport = {
  create: true,
  update: true,
  // 表单没有逐模型删除；模型只随供应商整体删除
  remove: false,
  fetch: true,
  fields: {
    label: true,
    context_window: true,
    max_output_tokens: true,
    input: true,
    // OpenCode 的思考档是 variants，逐档可带 settings，不用名字列表覆盖
    efforts: false,
  },
};

export function providerSupport(): ProviderSupport {
  return {
    create: true,
    update: true,
    remove: true,
    probe: true,
    fields: {
      label: true,
      protocol: true,
      base_url: true,
      // 额外请求头只能在 opencode 配置里维护，管理面不开放修改
      headers: false,
      api_key: true,
    },
    models: MODEL_SUPPORT,
    protocols: PROTOCOLS,
  };
}

export function manageSupport(): ManageSupport {
  return {
    provider: providerSupport(),
    models: MODEL_SUPPORT,
  };
}

export function manageLocation(): Location {
  return { directory: process.cwd() };
}

async function optional<T>(
  ctx: ManageContext,
  label: string,
  task: Promise<T>,
  fallback: T,
): Promise<T> {
  try {
    return await task;
  } catch (error) {
    ctx.log(`manage: ${label} failed: ${String(error)}`);
    return fallback;
  }
}

export async function readSnapshot(ctx: ManageContext): Promise<SnapshotState> {
  const client = await ctx.client();
  const location = manageLocation();
  const view = await readConfigView(client, location);
  const [providers, models, integrations] = await Promise.all([
    optional(
      ctx,
      "provider.list",
      client.provider.list({ location }).then((result) => result.data ?? []),
      [],
    ),
    optional(
      ctx,
      "model.list",
      client.model.list({ location }).then((result) => result.data ?? []),
      [],
    ),
    optional(
      ctx,
      "integration.list",
      client.integration.list({ location }).then((result) => result.data ?? []),
      [],
    ),
  ]);
  return {
    client,
    location,
    view,
    snapshot: buildProviderSnapshot({ view, providers, models, integrations }),
  };
}

export async function providersList(ctx: ManageContext): Promise<ProvidersListResult> {
  const state = await readSnapshot(ctx);
  return { providers: state.snapshot.entries.map((entry) => entry.spec) };
}

function getAt(value: unknown, segments: (string | number)[]): unknown {
  let current = value;
  for (const segment of segments) {
    if (current === null || typeof current !== "object") return undefined;
    current = (current as Record<string | number, unknown>)[segment];
  }
  return current;
}

/** 服务可能给配置补默认字段：期望值是 actual 的子集即可，删除仍要求键不存在 */
function contains(expected: unknown, actual: unknown): boolean {
  if (Array.isArray(expected)) {
    return (
      Array.isArray(actual) &&
      expected.length === actual.length &&
      expected.every((item, index) => contains(item, actual[index]))
    );
  }
  if (expected !== null && typeof expected === "object") {
    if (actual === null || typeof actual !== "object" || Array.isArray(actual)) return false;
    return Object.entries(expected as Record<string, unknown>).every(([key, value]) =>
      contains(value, (actual as Record<string, unknown>)[key]),
    );
  }
  return expected === actual;
}

function matchesEdits(document: ConfigDocument, edits: ConfigEdit[]): boolean {
  return edits.every((edit) => {
    const actual = getAt(document.info, edit.path);
    return edit.value === undefined ? actual === undefined : contains(edit.value, actual);
  });
}

function hasProvider(document: ConfigDocument, id: string): boolean {
  const providers = document.info.providers as Record<string, unknown> | undefined;
  return providers !== undefined && Object.hasOwn(providers, id);
}

function validateId(id: string): void {
  if (!/^[A-Za-z0-9][A-Za-z0-9._-]*$/.test(id)) {
    throw invalidParams(
      `provider id \`${id}\` must start with a letter or digit and use only letters, digits, dot, dash or underscore`,
    );
  }
}

function validateDraft(provider: ProviderSpec, existing: boolean): void {
  if (provider.id.length === 0) throw invalidParams("provider.id is required");
  if (!existing) validateId(provider.id);
  const seen = new Set<string>();
  for (const model of provider.models) {
    if (model.id.length === 0) throw invalidParams("model.id is required");
    if (seen.has(model.id)) throw invalidParams(`duplicate model id \`${model.id}\``);
    seen.add(model.id);
    if (
      model.context_window !== undefined &&
      (!Number.isInteger(model.context_window) || model.context_window <= 0)
    ) {
      throw invalidParams(`model \`${model.id}\` has an invalid context_window`);
    }
    if (
      model.max_output_tokens !== undefined &&
      (!Number.isInteger(model.max_output_tokens) || model.max_output_tokens <= 0)
    ) {
      throw invalidParams(`model \`${model.id}\` has an invalid max_output_tokens`);
    }
  }
}

function keyOf(provider: ProviderSaveParams): string | undefined {
  const value = provider.api_key;
  if (typeof value !== "string") return undefined;
  const trimmed = value.trim();
  return trimmed.length === 0 ? undefined : trimmed;
}

async function storeKey(
  ctx: ManageContext,
  client: OpenCodeClient,
  providerID: string,
  key: string,
): Promise<void> {
  try {
    const credentials = await client.credential.list();
    const active = credentials.find(
      (item) =>
        item.integrationID === providerID &&
        item.active &&
        item.value.type === "key",
    );
    if (active !== undefined && active.value.type === "key" && active.value.key === key) {
      return;
    }
    await client.credential.create({
      integrationID: providerID,
      value: { type: "key", key },
      activate: true,
    });
  } catch (error) {
    ctx.log(`manage: credential.create failed for ${providerID}: ${String(error)}`);
    throw new ManageError(
      `provider was saved, but the API key could not be stored: ${error instanceof Error ? error.message : String(error)}`,
    );
  }
}

export async function providerSave(
  ctx: ManageContext,
  params: ProviderSaveParams,
): Promise<ProviderSaveResult> {
  const draft: ProviderSpec = {
    ...params.provider,
    headers: params.provider.headers ?? {},
    models: params.provider.models ?? [],
  };
  const state = await readSnapshot(ctx);
  const existing = state.snapshot.byId.get(draft.id);
  validateDraft(draft, existing !== undefined);
  if (existing === undefined && (draft.base_url === undefined || draft.base_url.trim().length === 0)) {
    throw invalidParams("provider.base_url is required for a new provider");
  }
  if (existing !== undefined && !existing.spec.editable) {
    throw new ManageError(`provider \`${draft.id}\` is managed by a read-only config`);
  }

  const globalFile =
    existing === undefined ? await globalConfigFile(state.view.globalDirectory) : "";
  const plan = planProviderSave(state.snapshot, draft, globalFile);
  const key = keyOf(params);

  if (plan.edits.length > 0) {
    await serializeConfigWrites(async () => {
      const original = await readConfigText(plan.file);
      const source = original?.text ?? "{}\n";
      const updated = applyConfigEdits(source, plan.edits);
      try {
        await writeConfigText(plan.file, updated, original);
        await waitForConfig(
          state.client,
          state.location,
          (view) =>
            view.documents.some(
              (document) => samePath(document.path, plan.file) && matchesEdits(document, plan.edits),
            ),
        );
      } catch (error) {
        await restoreConfigText(plan.file, original);
        throw new ManageError(
          `opencode did not accept the config change; the file was restored: ${error instanceof Error ? error.message : String(error)}`,
        );
      }
    });
  }

  if (key !== undefined) {
    await storeKey(ctx, state.client, draft.id, key);
  }

  const after = await readSnapshot(ctx);
  const saved = after.snapshot.byId.get(draft.id);
  if (saved === undefined) {
    throw new ManageError(`provider \`${draft.id}\` was saved but is not visible after reload`);
  }
  return { provider: saved.spec };
}

export async function providerRemove(
  ctx: ManageContext,
  params: ProviderRemoveParams,
): Promise<void> {
  const id = params.id;
  if (id.length === 0) throw invalidParams("id is required");
  const state = await readSnapshot(ctx);
  const plan = planProviderRemove(state.snapshot, id);

  await serializeConfigWrites(async () => {
    const originals = new Map<string, Awaited<ReturnType<typeof readConfigText>>>();
    try {
      for (const item of plan.files) {
        const original = await readConfigText(item.file);
        originals.set(item.file, original);
        const source = original?.text ?? "{}\n";
        await writeConfigText(item.file, applyConfigEdits(source, item.edits), original);
      }
      await waitForConfig(state.client, state.location, (view) =>
        plan.files.every((item) =>
          view.documents
            .filter((document) => samePath(document.path, item.file))
            .every((document) => !hasProvider(document, id)),
        ),
      );
    } catch (error) {
      for (const [file, original] of originals) {
        await restoreConfigText(file, original);
      }
      throw new ManageError(
        `opencode did not remove the provider; the config was restored: ${error instanceof Error ? error.message : String(error)}`,
      );
    }
  });

  try {
    const credentials = await state.client.credential.list();
    for (const credential of credentials) {
      if (credential.integrationID !== id || credential.value.type !== "key") continue;
      try {
        await state.client.credential.remove({ credentialID: credential.id });
      } catch (error) {
        ctx.log(`manage: credential.remove failed for ${credential.id}: ${String(error)}`);
      }
    }
  } catch (error) {
    ctx.log(`manage: credential cleanup failed for ${id}: ${String(error)}`);
  }
}

async function probeKey(
  ctx: ManageContext,
  client: OpenCodeClient,
  params: ProviderProbeParams,
): Promise<string | undefined> {
  const draft = params.api_key?.trim();
  if (draft !== undefined && draft.length > 0) return draft;
  const providerID = params.provider;
  if (providerID === undefined || providerID.length === 0) return undefined;
  try {
    const credentials = await client.credential.list();
    const active = credentials.find(
      (item) =>
        item.integrationID === providerID &&
        item.active &&
        item.value.type === "key",
    );
    if (active !== undefined && active.value.type === "key") return active.value.key;
  } catch (error) {
    ctx.log(`manage: credential.list failed while probing ${providerID}: ${String(error)}`);
  }
  try {
    const view = await readConfigView(client, manageLocation());
    const names = new Set<string>();
    for (const document of view.documents) {
      const providers = document.info.providers as
        | Record<string, { env?: string[] }>
        | undefined;
      for (const name of providers?.[providerID]?.env ?? []) names.add(name);
    }
    for (const name of names) {
      const value = process.env[name];
      if (value !== undefined && value.length > 0) return value;
    }
  } catch (error) {
    ctx.log(`manage: env lookup failed while probing ${providerID}: ${String(error)}`);
  }
  return undefined;
}

export async function providerProbe(
  ctx: ManageContext,
  params: ProviderProbeParams,
): Promise<ProviderProbeResult> {
  const baseUrl = params.base_url?.trim();
  if (baseUrl === undefined || baseUrl.length === 0) throw invalidParams("base_url is required");
  const client = await ctx.client();
  const key = await probeKey(ctx, client, params);
  let result: Awaited<ReturnType<typeof probeEndpoint>>;
  try {
    result = await probeEndpoint({
      protocol: params.protocol,
      baseUrl,
      headers: params.headers ?? {},
      ...(key === undefined ? {} : { key }),
    });
  } catch (error) {
    if (error instanceof ProbeError) throw new ManageError(error.message);
    throw error;
  }
  const models: ManageModelSpec[] = result.models.map((model) => {
    const spec: ManageModelSpec = {
      id: model.id,
      label: model.label,
      is_default: false,
      input: ["text"],
      ...(params.provider === undefined ? {} : { provider: params.provider }),
    };
    if (model.context_window !== undefined) spec.context_window = model.context_window;
    if (model.max_output_tokens !== undefined) spec.max_output_tokens = model.max_output_tokens;
    return spec;
  });
  return { protocol: result.protocol, models };
}
