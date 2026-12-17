import { toGoalState } from "../opencode/goal.js";
import type { EventHandler } from "./context.js";

/**
 * 目标快照：opencode 的 `changed` 每写一次就发整份值（`null` 即清除），
 * 我们原样翻成 `goal` 事件。插件 RPC 事件走同一条事件流，类型是 `rpc.opencode.goal.changed`。
 */
export const goalEventHandlers: Record<string, EventHandler> = {
  "rpc.opencode.goal.changed": ({ runtime, session, state, data }) => {
    runtime.store.emit(state, {
      kind: "goal",
      session,
      goal: toGoalState(data.goal),
    });
  },
};
