import type { ContentBlock } from "../protocol/index.js";
import type { SessionState } from "./state.js";
import type { SessionStore } from "./store.js";

export function emitBlock(
  store: SessionStore,
  state: SessionState,
  turn: string,
  block: ContentBlock,
  send = true,
  at?: number,
  /** 子代理内部的活动：包一层归属，前端据此挂进父卡的树 */
  delegate?: string,
): void {
  store.emit(
    state,
    {
      kind: "content_delta",
      session: state.id,
      turn,
      seq: 0,
      block: delegate === undefined ? block : { kind: "delegated", delegate, block },
    },
    send,
    at,
  );
}

/** 子代理声明块：父卡带着这次调用，声明只补归属，不另起一行 */
export function subagentBlock(id: string, parentCallId: string): ContentBlock {
  return { kind: "subagent", id, parent_call_id: parentCallId };
}

/**
 * 注入文本的落点：有活动回合就落成 `Context`，没有就退回通知。
 *
 * 实时事件与历史合成共用这一条口径，免得重载前后同一段注入的呈现不一样。
 */
export function emitInjection(
  store: SessionStore,
  state: SessionState,
  turn: string | undefined,
  text: string,
  source: string,
  send = true,
  at?: number,
): void {
  if (text.length === 0) return;
  if (turn !== undefined) {
    emitBlock(store, state, turn, { kind: "context", source, text }, send, at);
    return;
  }
  store.emit(
    state,
    {
      kind: "notice",
      session: state.id,
      code: "opencode.synthetic",
      params: { text },
    },
    send,
    at,
  );
}

/** 同段帧共用 `segment`；只在拿到耗时时带上 `elapsed_ms`。 */
export function thinkingBlock(segment: string, text: string, elapsed?: number): ContentBlock {
  return elapsed === undefined
    ? { kind: "thinking", segment, text }
    : { kind: "thinking", segment, text, elapsed_ms: elapsed };
}

/** 历史消息里的 reasoning part 自带 `time.created` / `time.completed`（毫秒）。 */
export function reasoningElapsed(part: any): number | undefined {
  const created = part?.time?.created;
  const completed = part?.time?.completed;
  if (typeof created !== "number" || typeof completed !== "number") return undefined;
  return Math.max(0, completed - created);
}
