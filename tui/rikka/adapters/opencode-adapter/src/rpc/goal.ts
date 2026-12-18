import { isCommandExecutionError, isCommandNotFoundError } from "@opencode/client";
import { businessError, errorCode, invalidParams, response, type Request } from "../protocol/index.js";
import type { AdapterRuntime } from "../runtime.js";
import { requireString } from "./params.js";

/** 目标正文上限来自 opencode 的 /goal 插件；协议要求适配器先判 */
const MAX_OBJECTIVE = 4_000;

/** 目标的读在 `opencode/goal.ts`（attach 时也要用），这里只有四个控制方法：
 * 写在插件注册的 `/goal` 命令上 */

/** 控制只表达意图：命令执行完只说明 opencode 收下了，真实状态由 `changed` 事件回传 */
async function goalCommand(runtime: AdapterRuntime, request: Request, text: string): Promise<void> {
  const session = requireString(request.params, "session");
  if (!runtime.store.get(session)) throw businessError(`unknown session \`${session}\``, { session });
  const client = await runtime.client();
  try {
    await client.session.command({ sessionID: session, name: "goal", text });
  } catch (error) {
    // `/goal` 把“没有可暂停的目标”这类拒绝落成命令执行错误；还原成业务错误交给前端
    if (isCommandExecutionError(error)) throw businessError(error.message, { session });
    // 旧服务没有 goal 插件：命令不存在，按能力不可用报
    if (isCommandNotFoundError(error)) {
      throw businessError("opencode goal plugin is not available", { session }, errorCode.CAPABILITY_UNAVAILABLE);
    }
    throw error;
  }
  runtime.writer.send(response(request.id, null));
}

export async function goalSet(runtime: AdapterRuntime, request: Request): Promise<void> {
  const objective = requireString(request.params, "objective").trim();
  if (objective.length === 0) throw invalidParams("objective must not be empty");
  if (objective.length > MAX_OBJECTIVE) {
    throw invalidParams(`objective must be at most ${MAX_OBJECTIVE} characters`);
  }
  // opencode 按轮次封顶，没有 token 预算；带了就明说，别静默丢掉
  const budget = (request.params as Record<string, unknown>).token_budget;
  if (budget !== undefined && budget !== null) {
    throw businessError("opencode goals are budgeted in rounds, not tokens", {
      session: requireString(request.params, "session"),
    });
  }
  await goalCommand(runtime, request, objective);
}

export async function goalPause(runtime: AdapterRuntime, request: Request): Promise<void> {
  await goalCommand(runtime, request, "pause");
}

export async function goalResume(runtime: AdapterRuntime, request: Request): Promise<void> {
  await goalCommand(runtime, request, "resume");
}

export async function goalClear(runtime: AdapterRuntime, request: Request): Promise<void> {
  await goalCommand(runtime, request, "clear");
}

export const goalHandlers = {
  "goal.set": goalSet,
  "goal.pause": goalPause,
  "goal.resume": goalResume,
  "goal.clear": goalClear,
};
