//! 断线重建：丢掉本地投影，按 opencode 的历史从零排一遍回放。
import { zeroUsage } from "./usage.js";
import type { SessionState } from "./state.js";

/**
 * 清掉一个会话的本地投影，让下一次水合从 seq 1 重排。
 *
 * 回放与实时共用同一套发射函数，重建后前端看到的与一路没断的会话长得一样；
 * 差别只在序号起点，所以调用方必须随后发 `stream_rebuilt`，让在线前端重新附着。
 */
export function resetSession(state: SessionState): void {
  state.replay = [];
  state.seq = 0;
  state.activeTurn = undefined;
  state.turnUsage = zeroUsage();
  state.hydrated = false;
  state.hydrating = undefined;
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
  state.childSessions.clear();
  state.children.clear();
  state.childToolCalls.clear();
  state.boundCalls.clear();
  state.childSteps.clear();
  state.interruptTarget = undefined;
  state.retryAttempt = undefined;
  state.systemText = undefined;
  state.lastTokens = undefined;
  state.contextLimit = undefined;
  state.status = "idle";
}

/**
 * 断连期间这个会话有没有可能变了。
 *
 * 不认识的会话不重建：列表只翻 10 页，翻不到不等于被删了。
 */
export function needsRebuild(
  state: SessionState,
  info: any,
  active: Set<string>,
  lostAt: number,
): boolean {
  if (active.has(state.id)) return true;
  if (state.activeTurn !== undefined) return true;
  if (state.status === "working" || state.status === "waiting") return true;
  const updated = info?.time?.updated;
  return typeof updated === "number" && updated >= lostAt;
}
