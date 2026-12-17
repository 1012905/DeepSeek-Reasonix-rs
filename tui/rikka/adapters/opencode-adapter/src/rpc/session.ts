import {
  BusinessError,
  businessError,
  invalidParams,
  response,
  type Request,
  type SessionCreateParams,
} from "../protocol/index.js";
import { apiFailure } from "../opencode/errors.js";
import {
  catalog as modelCatalog,
  defaultModel,
  parseOptionalModel,
} from "../opencode/model-catalog.js";
import type { AdapterRuntime } from "../runtime.js";
import { forkBefore } from "../sessions/history.js";
import { hasUserMessage, renumberReplay, rewindAnchor, trimRewind } from "../sessions/rewind.js";
import { DEFAULT_EFFORT, normalizeModel } from "../sessions/state.js";
import { emitSystemPrompt } from "../sessions/system.js";
import { optionalNumber, parseCursor, requireString } from "./params.js";

export async function sessionCreate(runtime: AdapterRuntime, request: Request): Promise<void> {
  const params = request.params as unknown as SessionCreateParams;
  const client = await runtime.client();
  const location = { directory: params.cwd ?? process.cwd() };
  const model =
    parseOptionalModel(params.model) ??
    (await defaultModel(client, location, await modelCatalog(client, location), runtime.log));
  // 思考等级就是模型的 variant：新建时带上它，后续会话延续同一个档位
  const effort =
    typeof params.effort === "string" && params.effort.length > 0 ? params.effort : undefined;
  if (effort !== undefined && effort !== DEFAULT_EFFORT) {
    if (model === undefined) throw invalidParams("effort requires a model");
    model.variant = effort;
  }
  const agent = typeof params.agent === "string" && params.agent.length > 0 ? params.agent : undefined;
  const info = await client.session.create({
    ...(params.title === undefined || params.title.length === 0 ? {} : { title: params.title }),
    location,
    ...(agent === undefined ? {} : { agent }),
    ...(model === undefined ? {} : { model }),
  });

  const state = runtime.store.ensure(info.id);
  runtime.deleted.delete(info.id);
  runtime.store.upsertInfo(state, info, runtime.active.has(info.id));
  if (state.model === undefined && model !== undefined) state.model = normalizeModel(model);
  if (state.agent === undefined && agent !== undefined) state.agent = agent;
  state.hydrated = true;
  const firstCreation = !state.createdEmitted;
  state.createdEmitted = true;
  if (firstCreation) {
    runtime.store.emit(state, { kind: "session_created", meta: runtime.store.meta(state) });
    await emitSystemPrompt(runtime.store, state, client, runtime.log, true);
    runtime.emitStatusFields(state, true);
  }
  // `session.created` 事件可能先到并把 createdEmitted 置位；口径与创建分支无关，
  // 每次 create 都声明，保证新建会话一定有按钮
  runtime.store.emit(state, { kind: "status_usage", session: state.id, mode: "accumulate" });
  runtime.writer.send(response(request.id, { session: runtime.store.meta(state) }));
}

export async function sessionList(runtime: AdapterRuntime, request: Request): Promise<void> {
  const client = await runtime.client();
  const sessions = await runtime.listAllSessions(client);
  const active = await runtime.refreshActive(client);
  for (const info of sessions) {
    runtime.deleted.delete(info.id);
    const state = runtime.store.ensure(info.id);
    runtime.store.upsertInfo(state, info, active.has(info.id));
    if (runtime.hasPending(info.id)) state.status = "waiting";
  }
  runtime.writer.send(
    response(request.id, {
      sessions: sessions.map((info) => runtime.store.meta(runtime.store.ensure(info.id))),
    }),
  );
}

export async function sessionAttach(runtime: AdapterRuntime, request: Request): Promise<void> {
  const session = requireString(request.params, "session");
  if (runtime.deleted.has(session)) throw businessError(`unknown session \`${session}\``, { session });
  const client = await runtime.client();
  const limit = optionalNumber(request.params, "limit") ?? 100;
  if (!Number.isInteger(limit) || limit <= 0) throw invalidParams("limit must be a positive integer");
  const cappedLimit = Math.min(limit, 500);
  const cursor = parseCursor(request.params.cursor);

  const state = runtime.store.ensure(session);
  await runtime.hydrateSession(client, state);
  if (runtime.hasPending(session)) state.status = "waiting";
  else {
    state.status = state.activeTurn !== undefined || runtime.active.has(session) ? "working" : "idle";
  }

  const page = runtime.store.page(state, cursor, cappedLimit);
  runtime.writer.send(
    response(request.id, {
      session: runtime.store.meta(state),
      events: page.events,
      ...(page.nextCursor === undefined ? {} : { next_cursor: page.nextCursor }),
    }),
  );
  // 应答先落，确保前端已经有会话；口径事件随后到，重复附着重发也无害
  runtime.store.emit(state, { kind: "status_usage", session: state.id, mode: "accumulate" });
}

/// 分叉到 `at` 这一轮为止：新会话拿到该回合及之前的全部历史。
/// 历史先进 replay 再应答，前端随后 attach 就能拿到完整前缀。
export async function sessionFork(runtime: AdapterRuntime, request: Request): Promise<void> {
  const session = requireString(request.params, "session");
  const at = requireString(request.params, "at");
  if (runtime.deleted.has(session)) throw businessError(`unknown session \`${session}\``, { session });
  const client = await runtime.client();
  const boundary = await forkBefore(client, session, at);
  if (boundary === undefined) {
    throw businessError(`unknown turn \`${at}\``, { session });
  }
  let info: any;
  try {
    info = await client.session.fork({ sessionID: session, ...boundary });
  } catch (error) {
    throw apiFailure(error, session);
  }

  const state = runtime.store.ensure(info.id);
  runtime.deleted.delete(info.id);
  runtime.store.upsertInfo(state, info);
  // 历史由自己补，别等 session.created 事件再补一遍。
  state.createdEmitted = true;
  await runtime.hydrateSession(client, state);
  runtime.store.emit(state, { kind: "session_created", meta: runtime.store.meta(state) });
  runtime.store.emit(state, { kind: "status_usage", session: state.id, mode: "accumulate" });
  runtime.writer.send(response(request.id, { session: runtime.store.meta(state) }));
}

/**
 * 回退到 `at` 这一轮之前：先让 opencode 提交消息删除，再裁本地 replay
 * 和旧回合的临时表，发 `session_rewound`，最后按新回放让在线前端重新附着。
 * 只动对话，不还原工作区文件。
 */
export async function sessionRewind(runtime: AdapterRuntime, request: Request): Promise<void> {
  const session = requireString(request.params, "session");
  const at = requireString(request.params, "at");
  if (runtime.deleted.has(session)) throw businessError(`unknown session \`${session}\``, { session });
  if (runtime.rewinds.has(session)) {
    throw businessError("a rewind is already in progress", {
      session,
      code: "internal",
      retryable: true,
    });
  }

  runtime.rewinds.add(session);
  try {
    const client = await runtime.client();
    const state = runtime.store.ensure(session);
    await runtime.hydrateSession(client, state);

    await runtime.refreshActive(client);
    if (
      runtime.active.has(session) ||
      state.activeTurn !== undefined ||
      state.status === "working" ||
      state.status === "waiting" ||
      runtime.hasPending(session)
    ) {
      throw businessError("session is running", {
        session,
        code: "internal",
        retryable: true,
      });
    }

    const anchor = rewindAnchor(state, at);
    if (anchor === undefined) {
      throw businessError(`unknown turn \`${at}\``, { session });
    }
    if (!hasUserMessage(state, at)) {
      throw businessError(`turn \`${at}\` has no user message`, { session });
    }

    // 已有 stage 的回退会先还原它记录的文件；即便本次 files:false 也不能叠加。
    let info: { revert?: unknown };
    try {
      info = await client.session.get({ sessionID: session });
    } catch (error) {
      if ((error as { status?: number } | null)?.status === 404) {
        throw businessError(`unknown session \`${session}\``, { session });
      }
      throw apiFailure(error, session);
    }
    if (info.revert !== undefined && info.revert !== null) {
      throw businessError("session already has a staged rewind", {
        session,
        code: "protocol",
        retryable: false,
      });
    }

    let staged = false;
    try {
      const boundary = await client.session.revert.stage({
        sessionID: session,
        messageID: at,
        files: false,
      });
      staged = true;
      if (typeof boundary?.messageID === "string" && boundary.messageID !== at) {
        throw businessError("provider staged a different rewind boundary", {
          session,
          code: "internal",
          retryable: false,
        });
      }
      await client.session.revert.commit({ sessionID: session });
    } catch (error) {
      if (staged) {
        try {
          await client.session.revert.clear({ sessionID: session });
        } catch (clearError) {
          runtime.log(`session ${session}: revert clear after failure failed: ${String(clearError)}`);
        }
      }
      if (error instanceof BusinessError) throw error;
      throw apiFailure(error, session, at);
    }

    trimRewind(state, anchor);
    runtime.compactions.delete(session);
    runtime.active.delete(session);
    await runtime.refreshInfo(client, state);
    runtime.restoreStatus(state);
    state.updatedAt = Date.now();

    // 先用旧 seq 把事件发给在线前端，让它立即从 `at` 截断投影。
    runtime.store.emit(state, { kind: "session_rewound", session, at });
    // 再重排裁短后的 replay。新前端从 0 回放时不会在裁口看到 seq 空洞。
    renumberReplay(state);

    // replay 已经变了；让在线前端丢掉旧投影，从新的回放重新附着。只发不存：
    // 这条是控制信号，写进回放会让之后每次 attach 都回显一条通知
    runtime.store.signal({
      kind: "notice",
      session,
      code: "stream_rebuilt",
      params: {},
    });
    runtime.store.emit(state, { kind: "session_updated", meta: runtime.store.meta(state) });
    // 待办与子代理是整表快照，旧回合相关工作不能留在前端里。
    runtime.store.emit(state, { kind: "todos", session, todos: [] });
    runtime.store.emit(state, { kind: "subagents", session, subagents: [] });
    runtime.emitStatusFields(state, true);
    runtime.writer.send(response(request.id, null));
  } finally {
    runtime.rewinds.delete(session);
  }
}

export async function sessionRename(runtime: AdapterRuntime, request: Request): Promise<void> {
  const session = requireString(request.params, "session");
  const title = requireString(request.params, "title").trim();
  if (title.length === 0) throw invalidParams("title must not be empty");
  const client = await runtime.client();
  const state = runtime.store.ensure(session);
  await runtime.hydrateSession(client, state);
  await client.session.update({ sessionID: session, title });
  state.title = title;
  state.updatedAt = Date.now();
  runtime.store.emit(state, { kind: "session_updated", meta: runtime.store.meta(state) });
  runtime.writer.send(response(request.id, null));
}

export async function sessionDelete(runtime: AdapterRuntime, request: Request): Promise<void> {
  const session = requireString(request.params, "session");
  const client = await runtime.client();
  const state = runtime.store.get(session);
  await runtime.cancelPending(client, session, "session_stopped");
  try {
    await client.session.remove({ sessionID: session });
  } catch (error) {
    runtime.log(`session ${session}: remove failed: ${String(error)}`);
  }
  runtime.active.delete(session);
  runtime.rewinds.delete(session);
  runtime.compactions.delete(session);
  if (state) {
    runtime.store.emit(state, { kind: "session_removed", session });
  }
  runtime.deleted.add(session);
  runtime.store.drop(session);
  runtime.blobs.drop(session);
  runtime.writer.send(response(request.id, null));
}

export const sessionHandlers = {
  "session.create": sessionCreate,
  "session.list": sessionList,
  "session.attach": sessionAttach,
  "session.fork": sessionFork,
  "session.rewind": sessionRewind,
  "session.rename": sessionRename,
  "session.delete": sessionDelete,
};
