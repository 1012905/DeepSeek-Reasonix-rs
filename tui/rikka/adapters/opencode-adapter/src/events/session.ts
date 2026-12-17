import { mapErrorCode } from "../opencode/errors.js";
import type { AdapterRuntime } from "../runtime.js";
import { normalizeModel, sameModel, type ModelRef, type SessionState } from "../sessions/state.js";
import { emitSystemPrompt } from "../sessions/system.js";
import { addUsage } from "../sessions/usage.js";
import {
  completeActiveTurn,
  failActiveTurn,
  rememberMessageTurn,
} from "../sessions/turns.js";
import type { EventHandler } from "./context.js";

export const sessionEventHandlers: Record<string, EventHandler> = {
  "session.created": async ({ runtime, session, state, client, data, event }) => {
    runtime.deleted.delete(session);
    const info = await runtime.fetchSessionInfo(client, session, data, event.created);
    runtime.store.upsertInfo(state, info, runtime.active.has(session));
    if (!state.createdEmitted) {
      state.createdEmitted = true;
      runtime.store.emit(state, { kind: "session_created", meta: runtime.store.meta(state) });
      runtime.emitStatusFields(state, true);
      // 事件流可能先于 session/create 的应答到达；这里不声明口径，RPC 侧就会
      // 因为 createdEmitted 已置位而跳过，对话页的上下文字段就不是按钮
      runtime.store.emit(state, { kind: "status_usage", session: state.id, mode: "accumulate" });
    }
    await runtime.refreshContextLimit(client, state);
  },

  "session.renamed": ({ runtime, session, state, data }) => {
    if (typeof data.title === "string" && data.title.length > 0) state.title = data.title;
    state.updatedAt = Date.now();
    if (runtime.debug) runtime.log(`rename ${session} -> ${state.title}`);
    runtime.store.emit(state, { kind: "session_updated", meta: runtime.store.meta(state) });
  },

  "session.deleted": ({ runtime, session, state }) => {
    runtime.store.emit(state, { kind: "session_removed", session });
    runtime.deleted.add(session);
    runtime.store.drop(session);
    runtime.blobs.drop(session);
    runtime.active.delete(session);
  },

  "session.model.selected": ({ runtime, client, state, data }) => {
    const model = data.model as ModelRef | undefined;
    if (model && !sameModel(state.model, model)) {
      state.model = normalizeModel(model);
      state.updatedAt = Date.now();
      runtime.store.emit(state, { kind: "session_updated", meta: runtime.store.meta(state) });
      return runtime.refreshContextLimit(client, state);
    }
  },

  "session.agent.selected": async ({ runtime, state, client, data }) => {
    if (typeof data.agent === "string" && data.agent !== state.agent) {
      state.agent = data.agent;
      state.updatedAt = Date.now();
      runtime.store.emit(state, { kind: "session_updated", meta: runtime.store.meta(state) });
      // 换了代理就换了系统提示词：重发覆盖
      await emitSystemPrompt(runtime.store, state, client, runtime.log, true);
    }
  },

  "session.usage.updated": ({ runtime, state, data }) => {
    if (data.tokens) state.tokens = data.tokens;
    if (typeof data.cost === "number") state.cost = data.cost;
    runtime.emitStatusFields(state, true);
  },

  "session.status": ({ runtime, session, state, data }) => {
    handleStatusEvent(runtime, state, session, data);
  },

  "session.idle": ({ runtime, session, state }) => {
    state.retryAttempt = undefined;
    const closing = closureTurn(state);
    if (closing.stale && state.activeTurn !== undefined) return;
    if (closing.turn) completeActiveTurn(runtime.store, state);
    runtime.active.delete(session);
    runtime.store.setStatus(state, "idle");
    runtime.store.emit(state, { kind: "session_updated", meta: runtime.store.meta(state) });
  },

  "session.execution.started": ({ runtime, session, state }) => {
    // 新的执行开始，旧的打断请求已经收尾
    state.interruptTarget = undefined;
    state.retryAttempt = undefined;
    runtime.active.add(session);
    // 回合属于用户消息，不跟着执行开：投递事件会用它自己的消息 id 开回合
    runtime.store.setStatus(state, "working");
    runtime.store.emit(state, { kind: "session_updated", meta: runtime.store.meta(state) });
  },

  "session.execution.succeeded": async ({ runtime, session, state, client }) => {
    state.retryAttempt = undefined;
    const closing = closureTurn(state);
    if (closing.stale && state.activeTurn !== undefined) return;
    if (closing.turn) completeActiveTurn(runtime.store, state);
    runtime.active.delete(session);
    runtime.store.setStatus(state, "idle");
    await runtime.refreshInfo(client, state);
    runtime.store.emit(state, { kind: "session_updated", meta: runtime.store.meta(state) });
    runtime.emitStatusFields(state, true);
  },

  "session.execution.failed": async ({ runtime, session, state, client, data }) => {
    state.retryAttempt = undefined;
    const closing = closureTurn(state);
    if (closing.stale && state.activeTurn !== undefined) return;
    if (closing.turn) {
      const code = mapErrorCode(data.error);
      failActiveTurn(runtime.store, state, {
        code,
        message: String(data.error?.message ?? "opencode turn failed"),
        retryable: code === "rate_limit" || code === "internal",
        session,
        turn: closing.turn,
      });
    }
    runtime.active.delete(session);
    runtime.store.setStatus(state, "idle");
    await runtime.refreshInfo(client, state);
    runtime.store.emit(state, { kind: "session_updated", meta: runtime.store.meta(state) });
  },

  "session.execution.interrupted": ({ runtime, session, state, data }) => {
    state.retryAttempt = undefined;
    const closing = closureTurn(state);
    if (closing.stale && state.activeTurn !== undefined) return;
    if (closing.turn) {
      failActiveTurn(runtime.store, state, {
        code: "cancelled",
        message: closing.message ?? `turn interrupted (${String(data.reason ?? "user")})`,
        retryable: false,
        session,
        turn: closing.turn,
      });
    }
    runtime.active.delete(session);
    runtime.store.setStatus(state, "idle");
    runtime.store.emit(state, { kind: "session_updated", meta: runtime.store.meta(state) });
  },

  "session.step.started": ({ state, data }) => {
    // 走到新的 step 说明重试已经过去，下一次故障可以重新通知
    state.retryAttempt = undefined;
    rememberMessageTurn(state, data.assistantMessageID);
  },

  "session.step.ended": ({ runtime, state, data }) => {
    if (data.tokens) state.lastTokens = data.tokens;
    if (state.activeTurn) {
      if (data.tokens) addUsage(state.turnUsage, data.tokens);
      if (typeof data.cost === "number") state.turnUsage.cost_usd = (state.turnUsage.cost_usd ?? 0) + data.cost;
    }
    runtime.emitStatusFields(state, true);
  },

  "session.step.failed": ({ runtime, state, data }) => {
    if (data.tokens) state.lastTokens = data.tokens;
    if (state.activeTurn) {
      if (data.tokens) addUsage(state.turnUsage, data.tokens);
      if (typeof data.cost === "number") state.turnUsage.cost_usd = (state.turnUsage.cost_usd ?? 0) + data.cost;
    }
    runtime.emitStatusFields(state, true);
  },

  "session.retry.scheduled": ({ runtime, session, state, data }) => {
    markRetrying(runtime, state);
    rememberMessageTurn(state, data.assistantMessageID);
    noteRetry(runtime, state, session, data.attempt, data.error?.message);
  },
};

interface Closure {
  /** 这次收尾要关掉的回合；没有就不关 */
  turn?: string;
  /** 本地打断约定的收尾文案；外部事件没有 */
  message?: string;
  /** 事件属于已经收尾的旧执行，不能碰现在活跃的回合 */
  stale: boolean;
}

/**
 * 本地请求打断后，执行收尾事件只认当时那个回合。目标已经收尾或已经换成
 * 新回合时，说明事件属于旧执行；新回合还在跑，不能被顺手关掉。
 */
function closureTurn(state: SessionState): Closure {
  const target = state.interruptTarget;
  state.interruptTarget = undefined;
  if (target === undefined) return { turn: state.activeTurn, stale: false };
  if (target.turn !== null && state.activeTurn === target.turn) {
    return { turn: target.turn, message: target.message, stale: false };
  }
  return { message: target.message, stale: true };
}

/**
 * 自动重试只是后端在等上游：状态保持 `working`，不占「等待用户应答」。
 * 重试发生在已有回合里，不另开回合。
 */
function markRetrying(runtime: AdapterRuntime, state: SessionState): void {
  runtime.active.add(state.id);
  if (runtime.store.setStatus(state, "working")) {
    runtime.store.emit(state, { kind: "session_updated", meta: runtime.store.meta(state) });
  }
}

/**
 * 同一次重试会来两条事件（`session.status` 与 `session.retry.scheduled`），
 * 按 attempt 去重，正文里只留一条。
 */
function noteRetry(
  runtime: AdapterRuntime,
  state: SessionState,
  session: string,
  attempt: unknown,
  message: unknown,
): void {
  const value = typeof attempt === "number" ? attempt : undefined;
  if (value !== undefined && state.retryAttempt === value) return;
  state.retryAttempt = value;
  runtime.store.emit(state, {
    kind: "notice",
    session,
    code: "opencode.retry",
    params: {
      attempt: value === undefined ? "" : String(value),
      message: String(message ?? ""),
    },
  });
}

function handleStatusEvent(
  runtime: AdapterRuntime,
  state: SessionState,
  session: string,
  data: any,
): void {
  const type = data.status?.type ?? data.type;
  if (type === "busy") {
    state.retryAttempt = undefined;
    runtime.active.add(session);
    runtime.store.setStatus(state, "working");
    runtime.store.emit(state, { kind: "session_updated", meta: runtime.store.meta(state) });
  } else if (type === "retry") {
    markRetrying(runtime, state);
    noteRetry(runtime, state, session, data.status?.attempt, data.status?.message);
  } else {
    state.retryAttempt = undefined;
    runtime.active.delete(session);
    completeActiveTurn(runtime.store, state);
    runtime.store.setStatus(state, "idle");
    runtime.store.emit(state, { kind: "session_updated", meta: runtime.store.meta(state) });
  }
}
