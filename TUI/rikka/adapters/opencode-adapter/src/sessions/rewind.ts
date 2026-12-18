//! 回退后的本地历史与临时状态：先裁 replay，再让调用方补发会话快照。
import type { AdapterEvent } from "../protocol/index.js";
import { zeroUsage } from "./usage.js";
import type { SessionState } from "./state.js";

/// replay 里第一条属于 `at` 的事件；没有就说明本地历史已经裁掉了这个回合。
export function rewindAnchor(state: SessionState, at: string): number | undefined {
  for (let index = 0; index < state.replay.length; index += 1) {
    const entry = state.replay[index];
    if (entry !== undefined && eventTurn(entry.event) === at) return index;
  }
  return undefined;
}

/// `at` 必须是真的用户回合：历史重建与实时 prompt 都会先落 `user_message`。
export function hasUserMessage(state: SessionState, at: string): boolean {
  return state.replay.some(
    (entry) => entry.event.kind === "user_message" && entry.event.turn === at,
  );
}

/// 删掉 replay 里 `at` 及之后的事件，并清空只属于旧回合的临时表。
/// 调用前必须确认 `anchor` 是 `turn_started` / `user_message` 等属于 `at` 的事件。
export function trimRewind(state: SessionState, anchor: number): void {
  state.replay.splice(anchor);

  state.activeTurn = undefined;
  state.turnUsage = zeroUsage();
  state.paused = false;
  state.queued = [];
  state.emittedPromptIds.clear();
  state.inboxItems.clear();
  state.statusKey = "";
  state.streamed.clear();
  state.reasoningStarted.clear();
  state.reasoningSegments.clear();
  state.messageTurns.clear();
  state.toolCalls.clear();
  state.interruptTarget = undefined;
  state.retryAttempt = undefined;
}

/// 裁短后把 seq 重新排成 1..N：否则新前端从 0 回放会在裁口看到空洞，
/// 被判定为投影不完整。已经在线的前端由随后发出的 `stream_rebuilt` 通知重新附着。
export function renumberReplay(state: SessionState): void {
  state.replay.forEach((entry, index) => {
    const seq = index + 1;
    entry.seq = seq;
    if (entry.event.kind === "content_delta") entry.event = { ...entry.event, seq };
  });
  state.seq = state.replay.length;
}

function eventTurn(event: AdapterEvent): string | undefined {
  switch (event.kind) {
    case "turn_started":
    case "user_message":
    case "content_delta":
    case "turn_completed":
    case "turn_failed":
      return event.turn;
    default:
      return undefined;
  }
}
