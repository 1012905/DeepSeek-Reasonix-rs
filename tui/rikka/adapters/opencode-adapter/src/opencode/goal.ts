import { Goal } from "@opencode/schema/goal";
import type { GoalPhase, GoalState } from "../protocol/index.js";

/** 读一次目标：插件 RPC 的 `get`，没有就返回 `null` */
export async function fetchGoal(client: any, sessionID: string): Promise<GoalState | null> {
  try {
    const rpc = client.rpc(Goal.Definition) as { get: (input: { sessionID: string }) => Promise<unknown> };
    return toGoalState(await rpc.get({ sessionID }));
  } catch {
    // 老版本 opencode 没有这个插件：当作没有目标，别让 attach 失败
    return null;
  }
}

/**
 * opencode 的目标：`{id, objective, status, reason?, rounds, maxRounds, stalls?, boot, updatedAt}`。
 *
 * 阶段翻法：`active` 原样；`paused` 原样（评审判「阻塞」也是 pause，理由在 `reason` 里）；
 * `complete` 原样。opencode 没有外部条件的独立阶段，所以我们的 `blocked` 不会出现。
 */
export function toGoalState(goal: unknown): GoalState | null {
  if (!goal || typeof goal !== "object") return null;
  const record = goal as Record<string, unknown>;
  const id = typeof record.id === "string" ? record.id : "";
  const objective = typeof record.objective === "string" ? record.objective : "";
  if (id.length === 0) return null;
  const rounds = typeof record.rounds === "number" ? record.rounds : 0;
  const max = typeof record.maxRounds === "number" ? record.maxRounds : undefined;
  const reason = typeof record.reason === "string" && record.reason.length > 0 ? record.reason : undefined;
  return {
    id,
    objective,
    phase: phaseOf(record.status),
    // 轮次预算就是我们芯片上的 `r3/50`；opencode 没有 token 预算
    progress: { kind: "rounds", started: rounds, ...(max === undefined ? {} : { max }) },
    ...(reason === undefined ? {} : { reason }),
  };
}

function phaseOf(status: unknown): GoalPhase {
  return status === "paused" || status === "complete" ? status : "active";
}
