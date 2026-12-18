import type { AdapterError } from "../protocol/index.js";
import type { SessionState } from "./state.js";
import type { SessionStore } from "./store.js";
import { hasUsage, zeroUsage } from "./usage.js";

/** 记住的助手消息归属上限；更长会话里旧消息的迟到帧不再需要认领 */
const MESSAGE_TURN_LIMIT = 512;

/**
 * 步开始时就把助手消息记到回合名下，收尾帧再晚也认得出原主。
 * 没有进行中的回合（执行已收尾）时不记，内容会被丢掉而不是另起回合。
 */
export function rememberMessageTurn(state: SessionState, messageID: unknown): void {
  if (typeof messageID !== "string" || messageID.length === 0) return;
  const turn = state.activeTurn;
  if (turn === undefined) return;
  state.messageTurns.set(messageID, turn);
  if (state.messageTurns.size > MESSAGE_TURN_LIMIT) {
    const oldest = state.messageTurns.keys().next().value;
    if (oldest !== undefined) state.messageTurns.delete(oldest);
  }
}

/**
 * 内容帧的归属：先按助手消息认回合，第一次见到这条消息时交给当前回合。
 * 两者都没有说明内容属于已收尾的旧执行，丢掉。
 */
export function turnForMessage(state: SessionState, messageID: unknown): string | undefined {
  if (typeof messageID === "string" && messageID.length > 0) {
    const known = state.messageTurns.get(messageID);
    if (known !== undefined) return known;
  }
  const turn = state.activeTurn;
  if (turn === undefined) return undefined;
  rememberMessageTurn(state, messageID);
  return turn;
}

/**
 * 用户消息落成时开它的回合：回合 id 就是 provider 的 durable 消息 id，
 * 历史回放也按同一个 id 重建。已经有进行中的回合（steer）不另开，消息归当前回合。
 */
export function ensureTurn(store: SessionStore, state: SessionState, turn: string): string {
  if (state.activeTurn) return state.activeTurn;
  state.activeTurn = turn;
  state.turnUsage = zeroUsage();
  store.emit(state, { kind: "turn_started", session: state.id, turn });
  return turn;
}

export function completeActiveTurn(store: SessionStore, state: SessionState): void {
  const turn = state.activeTurn;
  if (!turn) return;
  store.emit(state, {
    kind: "turn_completed",
    session: state.id,
    turn,
    ...(hasUsage(state.turnUsage) ? { usage: state.turnUsage } : {}),
    ended_at_ms: Date.now(),
  });
  state.activeTurn = undefined;
  state.turnUsage = zeroUsage();
}

export function failActiveTurn(store: SessionStore, state: SessionState, error: AdapterError): void {
  const turn = state.activeTurn;
  if (!turn) return;
  store.emit(state, {
    kind: "turn_failed",
    session: state.id,
    turn,
    error: { ...error, turn },
    ended_at_ms: Date.now(),
  });
  state.activeTurn = undefined;
  state.turnUsage = zeroUsage();
}
