import type { PromptDelivery } from "../protocol/index.js";
import type { SessionState } from "./state.js";

/** opencode 的档位只有两档；我们的入队项也只记这两档 */
export function inboxDelivery(value: unknown): PromptDelivery {
  return value === "queue" ? "follow_up" : "steer";
}

/** 技能附件列表 → 技能名；两端都为空时返回 undefined，不编造名字 */
export function skillNamesOf(value: unknown): string[] | undefined {
  if (!Array.isArray(value)) return undefined;
  const names = value
    .map((entry: any) => {
      if (typeof entry?.name === "string" && entry.name.trim().length > 0) return entry.name;
      if (typeof entry?.id === "string" && entry.id.trim().length > 0) return entry.id;
      return "";
    })
    .filter((name) => name.length > 0);
  return names.length > 0 ? names : undefined;
}

/** 把一条 inbox 项记进会话：enqueued 事件与附着时的 list 补同步共用这一条口径 */
export function rememberInboxItem(state: SessionState, inboxID: string, item: any): void {
  const type = item?.type;
  const text = item?.payload?.text;
  if ((type !== "user" && type !== "synthetic") || typeof text !== "string") return;
  // 合成项的来源挂在 `payload.metadata` 上（旧服务也有放在 `item.metadata` 的）
  const source = item?.payload?.metadata?.source ?? item?.metadata?.source;
  const skills = skillNamesOf(item?.payload?.skills);
  state.inboxItems.set(inboxID, {
    text,
    delivery: inboxDelivery(item?.delivery),
    ...(skills === undefined ? {} : { skills }),
    ...(type === "synthetic"
      ? { synthetic: true, ...(typeof source === "string" && source.length > 0 ? { source } : {}) }
      : {}),
  });
}
