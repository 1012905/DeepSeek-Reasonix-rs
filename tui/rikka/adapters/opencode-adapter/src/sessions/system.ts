import type { OpenCodeClient } from "@opencode/client";
import type { SessionState } from "./state.js";
import type { SessionStore } from "./store.js";

/**
 * 上报会话当前代理的系统提示词。
 *
 * opencode 在请求时才把环境信息、AGENTS.md 与工具说明叠上去，没有接口能拿到
 * 拼装后的整段；这里只发 agent 定义里的那段，重发即覆盖，空文本表示清空。
 * `send` 为假时只进回放，供 `session.attach` 的分页带出。
 */
export async function emitSystemPrompt(
  store: SessionStore,
  state: SessionState,
  client: OpenCodeClient,
  log: (message: string) => void,
  send: boolean,
): Promise<void> {
  if (state.agent === undefined) return;
  try {
    const result = await client.agent.get({
      agentID: state.agent,
      location: { directory: state.cwd ?? process.cwd() },
    });
    const text = result.data?.system?.trim();
    // 换到没有系统提示词的 agent 时发空文本，前端据此清掉旧块
    const prompt = text ?? "";
    if (prompt === (state.systemText ?? "")) return;
    state.systemText = prompt.length === 0 ? undefined : prompt;
    store.emit(state, { kind: "system_prompt", session: state.id, text: prompt }, send);
  } catch (error) {
    log(`session ${state.id}: agent system prompt unavailable: ${String(error)}`);
  }
}
