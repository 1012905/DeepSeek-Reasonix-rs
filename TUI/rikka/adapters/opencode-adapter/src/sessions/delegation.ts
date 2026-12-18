//! 子代理归属：把子会话的活动挂到发起它的那张工具卡下
//!
//! opencode 的子代理跑在自己的会话里，父会话只看得到一次 `subagent`/`task` 调用。
//! 这里做三件事：认出子会话、把它对到父调用、把它的工具活动包成 `delegated` 转发。
//! 文本与思考不上树（协议只收工具类块），回合边界也不转发——子会话的回合是它自己的

import type { BlobStore } from "../blobs.js";
import type { ContentBlock } from "../protocol/index.js";
import { emitBlock, subagentBlock } from "./blocks.js";
import { emitToolDiffs } from "./diffs.js";
import type { ChildSessionInfo, SessionState } from "./state.js";
import type { SessionStore } from "./store.js";
import { emitToolResult, keyFieldOf, TOOL_NAME_FALLBACK, toolArguments } from "./tool.js";

/**
 * 会开子会话的工具名：本 fork 叫 `subagent`，上游叫 `task`。
 * 认名字只发生在这里，前端只认协议里的归属
 */
const SUBAGENT_TOOLS = new Set(["subagent", "task"]);

export function isSubagentTool(name: string): boolean {
  return SUBAGENT_TOOLS.has(name);
}

/**
 * 子会话里值得转发的工具事件；文本、思考与回合边界都不上树。
 * `input.started` 也转发：名字只在那一帧里带，晚到的 `called` 没有 name
 */
export function forwardsChildEvent(type: string): boolean {
  return (
    type === "session.created" ||
    type === "session.tool.input.started" ||
    type === "session.tool.called" ||
    type === "session.tool.success" ||
    type === "session.tool.failed"
  );
}

/** 工具结果 metadata 里的子会话 id：opencode 的 subagent/task 成功后会带上 */
export function childSessionOf(metadata: unknown): string | undefined {
  if (metadata === null || typeof metadata !== "object") return undefined;
  const record = metadata as { sessionId?: unknown; sessionID?: unknown };
  const id = record.sessionId ?? record.sessionID;
  return typeof id === "string" && id.length > 0 ? id : undefined;
}

/** `session.created` 里的子会话信息；不是子会话（没有 parentID）时返回 undefined */
export function childFromCreated(
  id: string,
  data: any,
): ChildSessionInfo | undefined {
  const parent = typeof data?.parentID === "string" && data.parentID.length > 0 ? data.parentID : undefined;
  if (parent === undefined) return undefined;
  const created = timeOf(data?.time?.created);
  return {
    parent,
    ...(typeof data?.agent === "string" && data.agent.length > 0 ? { agent: data.agent } : {}),
    ...(typeof data?.title === "string" && data.title.length > 0 ? { title: data.title } : {}),
    ...(created === undefined ? {} : { createdAt: created }),
  };
}

/**
 * 子会话归属的簿记：实时绑定与回放复原共用同一份，
 * 这样水合之后到达的子活动仍然找得到该挂的父卡
 */
export function recordChild(
  state: SessionState,
  childId: string,
  callId: string,
  turn: string,
): void {
  state.children.set(childId, { callId, turn });
  state.boundCalls.add(callId);
  if (!state.childSteps.has(childId)) state.childSteps.set(childId, 0);
}

/**
 * 把子会话绑到父调用：父调用优先按结果 metadata 给，缺省在在途调用里挑一个。
 * 声明块一发出，后续 `delegated` 就有地方可挂。父会话不是本会话的子会话不绑。
 * 先按兜底绑过、之后结果 metadata 指到另一张卡的，改绑并重发一次声明
 */
export function bindChild(
  store: SessionStore,
  state: SessionState,
  childId: string,
  parentCallId?: string,
): boolean {
  const bound = state.children.get(childId);
  if (bound !== undefined && (parentCallId === undefined || parentCallId === bound.callId)) return true;
  const info = state.childSessions.get(childId);
  if (info?.parent !== undefined && info.parent !== state.id) return false;
  const callId = parentCallId ?? pickParentCall(state, info?.agent);
  if (callId === undefined) return false;
  const turn = bound?.turn ?? state.activeTurn;
  if (turn === undefined) return false;
  recordChild(state, childId, callId, turn);
  emitBlock(store, state, turn, subagentBlock(childId, callId));
  return true;
}

/** 子代理活动：调用与结果包一层归属，父卡的折叠行同时跟一步过程帧 */
export async function forwardChildEvent(
  store: SessionStore,
  state: SessionState,
  blobs: BlobStore,
  childId: string,
  type: string,
  data: any,
  at?: number,
): Promise<void> {
  if (type === "session.created") {
    const info = childFromCreated(childId, data);
    if (info !== undefined) state.childSessions.set(childId, info);
    bindChild(store, state, childId);
    return;
  }
  // 子会话先于声明被看到时补绑一次；仍绑不上的事件丢掉，不猜
  const binding = state.children.get(childId) ?? (bindChild(store, state, childId) ? state.children.get(childId) : undefined);
  if (binding === undefined) return;

  if (type === "session.tool.input.started") {
    const callId = String(data?.id ?? "");
    const name = String(data?.name ?? "");
    if (callId.length > 0 && name.length > 0) {
      state.childToolCalls.set(childKey(childId, callId), { name, input: undefined });
    }
    return;
  }

  if (type === "session.tool.called") {
    const callId = String(data?.id ?? "");
    if (callId.length === 0) return;
    const key = childKey(childId, callId);
    // `called` 只带 id 与入参，名字来自先到的 `input.started`；缺帧时退回占位
    const name = state.childToolCalls.get(key)?.name ?? TOOL_NAME_FALLBACK;
    state.childToolCalls.set(key, { name, input: data?.input });
    emitChildCall(store, state, binding, childId, callId, name, data?.input, true, at);
    emitProgress(store, state, binding, childId, name, data?.input, at);
    return;
  }

  if (type === "session.tool.success" || type === "session.tool.failed") {
    const callId = String(data?.id ?? "");
    if (callId.length === 0) return;
    const key = childKey(childId, callId);
    const call = state.childToolCalls.get(key);
    state.childToolCalls.delete(key);
    await emitToolResult(
      store,
      state,
      binding.turn,
      blobs,
      {
        callId,
        name: call?.name,
        input: call?.input,
        content: data?.content ?? [],
        ...(type === "session.tool.failed"
          ? { error: String(data?.error?.message ?? "tool failed") }
          : {}),
      },
      true,
      timeOf(data?.time?.end) ?? at,
      childId,
    );
    if (type === "session.tool.success") {
      emitToolDiffs(
        store,
        state,
        binding.turn,
        callId,
        data?.metadata,
        true,
        timeOf(data?.time?.end) ?? at,
        childId,
      );
    }
  }
}

/** 子会话的一条调用：标题按关键字段压成摘要，正文留给结果 */
export function emitChildCall(
  store: SessionStore,
  state: SessionState,
  binding: { callId: string; turn: string },
  childId: string,
  callId: string,
  name: string,
  input: unknown,
  send: boolean,
  at?: number,
): void {
  const keyField = keyFieldOf(name, input);
  const block: ContentBlock = {
    kind: "tool_call",
    call_id: callId,
    name,
    arguments: toolArguments(name, input, state.cwd),
    ...(keyField === undefined ? {} : { key_field: keyField }),
  };
  emitBlock(store, state, binding.turn, block, send, at, childId);
}

/** 父卡折叠行的一步：`3. read README.md`，序号由子会话自己数 */
function emitProgress(
  store: SessionStore,
  state: SessionState,
  binding: { callId: string; turn: string },
  childId: string,
  name: string,
  input: unknown,
  at?: number,
): void {
  const steps = (state.childSteps.get(childId) ?? 0) + 1;
  state.childSteps.set(childId, steps);
  const field = keyFieldOf(name, input);
  const value = field === undefined ? undefined : keyValue(input, field);
  emitBlock(
    store,
    state,
    binding.turn,
    {
      kind: "tool_progress",
      call_id: binding.callId,
      text: value === undefined ? `${steps}. ${name}` : `${steps}. ${name} ${value}`,
    },
    true,
    at,
  );
}

/** 在途的子代理调用里挑一个还没绑过的；给了代理名就优先同名 */
function pickParentCall(state: SessionState, agent?: string): string | undefined {
  let fallback: string | undefined;
  for (const [callId, call] of state.toolCalls) {
    if (!isSubagentTool(call.name) || state.boundCalls.has(callId)) continue;
    if (agent !== undefined && sameAgent(call.input, agent)) return callId;
    fallback = callId;
  }
  return fallback;
}

function sameAgent(input: unknown, agent: string): boolean {
  if (input === null || typeof input !== "object") return false;
  const record = input as Record<string, unknown>;
  const value = record.subagent_type ?? record.subagentType ?? record.agent;
  return typeof value === "string" && value === agent;
}

/** 关键字段的展示值：只有标量能直接上标题，与前端同一口径 */
function keyValue(input: unknown, field: string): string | undefined {
  if (input === null || typeof input !== "object") return undefined;
  const value = (input as Record<string, unknown>)[field];
  if (typeof value === "string") return value;
  if (typeof value === "number" || typeof value === "boolean") return String(value);
  return undefined;
}

function childKey(childId: string, callId: string): string {
  return `${childId}:${callId}`;
}

function timeOf(value: unknown): number | undefined {
  return typeof value === "number" && Number.isFinite(value) ? value : undefined;
}
