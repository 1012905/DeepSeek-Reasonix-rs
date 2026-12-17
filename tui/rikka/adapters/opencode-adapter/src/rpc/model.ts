import {
  businessError,
  invalidParams,
  response,
  type AgentSpec,
  type ModelSpec,
  type Request,
} from "../protocol/index.js";
import { apiFailure } from "../opencode/errors.js";
import {
  catalog as modelCatalog,
  defaultModel,
  parseModelRef,
} from "../opencode/model-catalog.js";
import type { AdapterRuntime } from "../runtime.js";
import { DEFAULT_EFFORT, baseModel, modelKey, normalizeModel } from "../sessions/state.js";
import { emitSystemPrompt } from "../sessions/system.js";
import { requireString } from "./params.js";

export async function modelsList(runtime: AdapterRuntime, request: Request): Promise<void> {
  const client = await runtime.client();
  const location = { directory: process.cwd() };
  const catalog = await modelCatalog(client, location);
  const preferred = await defaultModel(client, location, catalog, runtime.log);
  const models: ModelSpec[] = catalog
    .filter((model) => model.enabled && (model.type === undefined || model.type === "chat"))
    .map((model) => {
      // 供应商单独上报，选择器按它分节；模型 id 与上下文窗口不上屏
      const provider = model.providerID.trim();
      const efforts = effortsOf(model);
      return {
        id: modelKey({ providerID: model.providerID, id: model.id }),
        label: model.name?.trim() || model.id,
        ...(provider.length === 0 ? {} : { provider }),
        ...(efforts.length === 0 ? {} : { efforts }),
        is_default:
          preferred !== undefined &&
          preferred.providerID === model.providerID &&
          preferred.id === model.id,
      };
    })
    .sort((left, right) => left.id.localeCompare(right.id));
  runtime.writer.send(response(request.id, { models }));
}

/// Variants are the model's thinking levels; `default` leads the list because
/// "follow the provider default" is always reachable and produces no variant.
export function effortsOf(model: { variants: Array<{ id: string }> }): string[] {
  const ids = model.variants
    .map((variant) => variant.id.trim())
    .filter((id) => id.length > 0 && id !== DEFAULT_EFFORT);
  if (ids.length === 0) return [];
  return [DEFAULT_EFFORT, ...new Set(ids)];
}

export async function modelSet(runtime: AdapterRuntime, request: Request): Promise<void> {
  const session = requireString(request.params, "session");
  const value = requireString(request.params, "model");
  if (runtime.deleted.has(session)) throw businessError(`unknown session \`${session}\``, { session });
  const client = await runtime.client();
  const state = runtime.store.get(session) ?? runtime.store.ensure(session);
  await runtime.hydrateSession(client, state);
  const model = parseModelRef(value);
  try {
    await client.session.switchModel({ sessionID: session, model });
  } catch (error) {
    throw apiFailure(error, session);
  }
  state.model = normalizeModel(model);
  state.updatedAt = Date.now();
  runtime.store.emit(state, { kind: "session_updated", meta: runtime.store.meta(state) });
  await runtime.refreshContextLimit(client, state);
  runtime.writer.send(response(request.id, null));
}

/// 思考等级就是模型的 variant：切档等价于用同一个模型、换 variant 再切换。
export async function effortSet(runtime: AdapterRuntime, request: Request): Promise<void> {
  const session = requireString(request.params, "session");
  const value = requireString(request.params, "effort");
  if (runtime.deleted.has(session)) throw businessError(`unknown session \`${session}\``, { session });
  const client = await runtime.client();
  const state = runtime.store.get(session) ?? runtime.store.ensure(session);
  await runtime.hydrateSession(client, state);
  const current = state.model;
  if (current === undefined) {
    throw invalidParams("session has no model; pick one before choosing a thinking level");
  }
  const model =
    value === DEFAULT_EFFORT ? baseModel(current) : { ...baseModel(current), variant: value };
  try {
    await client.session.switchModel({ sessionID: session, model });
  } catch (error) {
    throw apiFailure(error, session);
  }
  state.model = normalizeModel(model);
  state.updatedAt = Date.now();
  runtime.store.emit(state, { kind: "session_updated", meta: runtime.store.meta(state) });
  runtime.writer.send(response(request.id, null));
}

export async function agentsList(runtime: AdapterRuntime, request: Request): Promise<void> {
  const client = await runtime.client();
  const location = { directory: process.cwd() };
  const listed = await client.agent.list({ location });
  // `agent.list` 把当前默认 agent 排在最前；子代理与隐藏项本来就不能被选中。
  const agents: AgentSpec[] = (listed.data ?? [])
    .filter((agent) => agent.mode !== "subagent" && !agent.hidden)
    .map((agent, index) => {
      const description = agent.description?.trim();
      return {
        id: agent.id,
        label: agent.name?.trim() || agent.id,
        ...(description ? { description } : {}),
        is_default: index === 0,
      };
    });
  runtime.writer.send(response(request.id, { agents }));
}

export async function agentSet(runtime: AdapterRuntime, request: Request): Promise<void> {
  const session = requireString(request.params, "session");
  const value = requireString(request.params, "agent");
  if (runtime.deleted.has(session)) throw businessError(`unknown session \`${session}\``, { session });
  const client = await runtime.client();
  const state = runtime.store.get(session) ?? runtime.store.ensure(session);
  await runtime.hydrateSession(client, state);
  try {
    await client.session.switchAgent({ sessionID: session, agent: value });
  } catch (error) {
    throw apiFailure(error, session);
  }
  state.agent = value;
  state.updatedAt = Date.now();
  runtime.store.emit(state, { kind: "session_updated", meta: runtime.store.meta(state) });
  // 换了代理就换了系统提示词：重发覆盖
  await emitSystemPrompt(runtime.store, state, client, runtime.log, true);
  runtime.writer.send(response(request.id, null));
}

export const modelHandlers = {
  "models.list": modelsList,
  "model.set": modelSet,
  "effort.set": effortSet,
  "agents.list": agentsList,
  "agent.set": agentSet,
};
