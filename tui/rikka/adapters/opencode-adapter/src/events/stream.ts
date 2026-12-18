import { emitBlock, thinkingBlock } from "../sessions/blocks.js";
import { bindChild, childSessionOf } from "../sessions/delegation.js";
import { emitToolDiffs } from "../sessions/diffs.js";
import type { SessionState } from "../sessions/state.js";
import { emitToolResult, keyFieldOf, TOOL_NAME_FALLBACK, toolArguments } from "../sessions/tool.js";
import { rememberMessageTurn, turnForMessage } from "../sessions/turns.js";
import type { EventHandler } from "./context.js";

export const streamEventHandlers: Record<string, EventHandler> = {
  "session.text.delta": ({ runtime, state, data }) => {
    const turn = turnForMessage(state, data.assistantMessageID);
    if (typeof data.delta === "string" && data.delta.length > 0) {
      markStreamed(state, textStreamedKey(data));
      if (turn) emitBlock(runtime.store, state, turn, { kind: "text", text: data.delta });
    }
  },

  "session.text.ended": ({ runtime, state, data }) => {
    const turn = turnForMessage(state, data.assistantMessageID);
    if (
      typeof data.text === "string" &&
      data.text.length > 0 &&
      !takeStreamed(state, textStreamedKey(data)) &&
      turn
    ) {
      emitBlock(runtime.store, state, turn, { kind: "text", text: data.text });
    }
  },

  "session.reasoning.started": ({ state, data, event }) => {
    reasoningSegment(state, data, event.created);
    rememberMessageTurn(state, data.assistantMessageID);
  },

  "session.reasoning.delta": ({ runtime, state, data }) => {
    const turn = turnForMessage(state, data.assistantMessageID);
    if (typeof data.delta === "string" && data.delta.length > 0) {
      const segment = reasoningSegment(state, data);
      markStreamed(state, `reasoning:${segment}`);
      if (turn) emitBlock(runtime.store, state, turn, thinkingBlock(segment, data.delta));
    }
  },

  "session.reasoning.ended": ({ runtime, state, data, event }) => {
    const turn = turnForMessage(state, data.assistantMessageID);
    const segment = takeReasoningSegment(state, data);
    const elapsed = takeReasoningElapsed(state, segment, event.created);
    const streamed = takeStreamed(state, `reasoning:${segment}`);
    const text = typeof data.text === "string" ? data.text : "";
    if (!turn) return;
    if (elapsed !== undefined) {
      const payload = text.length > 0 && !streamed ? text : "";
      emitBlock(runtime.store, state, turn, thinkingBlock(segment, payload, elapsed));
    } else if (text.length > 0 && !streamed) {
      emitBlock(runtime.store, state, turn, thinkingBlock(segment, text));
    }
  },

  // 名字只随输入开始送到：`called`、成功与失败帧都不带 name
  "session.tool.input.started": ({ state, data }) => {
    const callId = String(data.id ?? "");
    const name = String(data.name ?? "");
    if (callId.length === 0 || name.length === 0) return;
    state.toolCalls.set(callId, { name, input: undefined });
  },

  "session.tool.called": ({ runtime, state, data }) => {
    const turn = turnForMessage(state, data.assistantMessageID);
    if (!turn) return;
    const callId = String(data.id ?? "");
    const name = state.toolCalls.get(callId)?.name ?? TOOL_NAME_FALLBACK;
    state.toolCalls.set(callId, { name, input: data.input });
    emitBlock(runtime.store, state, turn, {
      kind: "tool_call",
      call_id: callId,
      name,
      arguments: toolArguments(name, data.input, state.cwd),
      key_field: keyFieldOf(name, data.input),
    });
  },

  "session.tool.success": async ({ runtime, state, data }) => {
    const turn = turnForMessage(state, data.assistantMessageID);
    if (!turn) return;
    const callId = String(data.id ?? "");
    const call = state.toolCalls.get(callId);
    state.toolCalls.delete(callId);
    await emitToolResult(runtime.store, state, turn, runtime.blobs, {
      callId,
      name: call?.name,
      input: call?.input,
      content: data.content ?? [],
    });
    emitToolDiffs(runtime.store, state, turn, callId, data.metadata);
    // 子代理工具的 metadata 带着它开的子会话：认下来，之后的活动才有地方挂
    const childId = childSessionOf(data.metadata);
    if (childId !== undefined) bindChild(runtime.store, state, childId, callId);
  },

  "session.tool.failed": async ({ runtime, state, data }) => {
    const turn = turnForMessage(state, data.assistantMessageID);
    if (!turn) return;
    const callId = String(data.id ?? "");
    const call = state.toolCalls.get(callId);
    state.toolCalls.delete(callId);
    await emitToolResult(runtime.store, state, turn, runtime.blobs, {
      callId,
      name: call?.name,
      input: call?.input,
      content: data.content ?? [],
      error: String(data.error?.message ?? "tool failed"),
    });
  },
};

function markStreamed(state: SessionState, key: string): void {
  state.streamed.add(key);
}

function takeStreamed(state: SessionState, key: string): boolean {
  return state.streamed.delete(key);
}

function textStreamedKey(data: any): string {
  return `text:${data.assistantMessageID ?? "unknown"}`;
}

/** 段标识在 started 时定下，delta 与 ended 共用，不依赖 delta 事件自带哪些字段。 */
function reasoningSegment(state: SessionState, data: any, created?: number): string {
  const key = String(data.assistantMessageID ?? "unknown");
  const existing = state.reasoningSegments.get(key);
  if (existing) return existing;
  const segment = `${key}:${data.ordinal ?? "0"}`;
  state.reasoningSegments.set(key, segment);
  state.reasoningStarted.set(segment, typeof created === "number" ? created : Date.now());
  return segment;
}

function takeReasoningSegment(state: SessionState, data: any): string {
  const segment = reasoningSegment(state, data);
  state.reasoningSegments.delete(String(data.assistantMessageID ?? "unknown"));
  return segment;
}

function takeReasoningElapsed(state: SessionState, segment: string, ended?: number): number | undefined {
  const started = state.reasoningStarted.get(segment);
  state.reasoningStarted.delete(segment);
  if (started === undefined) return undefined;
  const finish = typeof ended === "number" ? ended : Date.now();
  return Math.max(0, finish - started);
}
