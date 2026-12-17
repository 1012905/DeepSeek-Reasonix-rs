import type { OpenCodeClient } from "@opencode/client";
import type { AnyOpenCodeEvent } from "../opencode/connection.js";
import type { AdapterRuntime } from "../runtime.js";
import { compactionEventHandlers } from "./compaction.js";
import { goalEventHandlers } from "./goal.js";
import type { EventHandler } from "./context.js";
import { noticeEventHandlers } from "./notices.js";
import { requestEventHandlers } from "./requests.js";
import { sessionEventHandlers } from "./session.js";
import { streamEventHandlers } from "./stream.js";
import { forwardsChildEvent, forwardChildEvent } from "../sessions/delegation.js";

const eventHandlers: Record<string, EventHandler> = {
  ...sessionEventHandlers,
  ...streamEventHandlers,
  ...requestEventHandlers,
  ...compactionEventHandlers,
  ...noticeEventHandlers,
  ...goalEventHandlers,
};

/** 子代理事件里唯一需要冒到父会话的：审批与表单。 */
const CHILD_EVENT_TYPES = new Set([
  "permission.asked",
  "permission.replied",
  "form.created",
  "form.replied",
  "form.cancelled",
]);

export async function routeEvent(runtime: AdapterRuntime, event: AnyOpenCodeEvent): Promise<void> {
  // 这一步发出的事件都按 provider 的时刻记时；事件序号是串行的，不会串台
  runtime.store.mark(typeof event.created === "number" ? event.created : undefined);
  try {
    await dispatchEvent(runtime, event);
  } finally {
    runtime.store.mark(undefined);
  }
}

async function dispatchEvent(runtime: AdapterRuntime, event: AnyOpenCodeEvent): Promise<void> {
  if (event.type === "server.connected") return;
  const session = eventSessionId(event);
  if (runtime.debug) runtime.log(`event ${event.type} session=${session ?? "-"}`);
  if (!session) return;
  if (session === "global") {
    runtime.store.emitGlobal({
      kind: "notice",
      code: "opencode.global",
      params: { text: JSON.stringify(event.data ?? {}) },
    });
    return;
  }
  if (event.type === "session.created") {
    runtime.deleted.delete(session);
  } else if (runtime.deleted.has(session)) {
    return;
  }
  // 前端没见过的会话被删掉（多半是子代理）不必再查一次，也不能通知前端。
  if (event.type === "session.deleted" && runtime.store.get(session) === undefined) {
    runtime.forget(session);
    return;
  }

  let client: OpenCodeClient;
  try {
    client = await runtime.client();
  } catch (error) {
    runtime.log(`event ${event.type}: no client: ${String(error)}`);
    return;
  }

  const handler = eventHandlers[event.type];
  const root = await runtime.rootOf(client, session);
  const state = runtime.store.get(root) ?? runtime.store.ensure(root);
  await runtime.hydrateSession(client, state);

  if (root !== session) {
    // 子会话的审批与表单冒到父会话上；工具活动挂进父卡的子树，其余一律不上正文
    if (CHILD_EVENT_TYPES.has(event.type)) {
      if (handler) await handler({ runtime, session, state, client, event, data: event.data ?? {} });
      return;
    }
    if (forwardsChildEvent(event.type)) {
      await forwardChildEvent(
        runtime.store,
        state,
        runtime.blobs,
        session,
        event.type,
        event.data ?? {},
        event.created,
      );
    }
    return;
  }

  if (!handler) return;

  await handler({ runtime, session, state, client, event, data: event.data ?? {} });
}

function eventSessionId(event: AnyOpenCodeEvent): string | undefined {
  const data = event.data;
  if (event.type === "form.created") {
    const id = data?.form?.sessionID;
    return typeof id === "string" ? id : undefined;
  }
  const id = data?.sessionID;
  return typeof id === "string" ? id : undefined;
}
