import { apiFailure } from "../opencode/errors.js";
import { buildFormAnswer, permissionDecision } from "../forms/index.js";
import { businessError, response, type AdapterEvent, type Request } from "../protocol/index.js";
import type { AdapterRuntime, PendingRequest } from "../runtime.js";
import { requireString } from "./params.js";

// 结算事件可能先于 RPC 应答到达；只有本调用仍持有 pending 时才补发事件
function settle(
  runtime: AdapterRuntime,
  pending: PendingRequest,
  requestId: string,
  event: AdapterEvent,
): void {
  if (runtime.pending.get(requestId) !== pending) return;
  runtime.pending.delete(requestId);
  const state = runtime.store.ensure(pending.root);
  runtime.store.emit(state, event);
  runtime.restoreStatus(state);
  runtime.store.emit(state, { kind: "session_updated", meta: runtime.store.meta(state) });
}

export async function uiResponse(runtime: AdapterRuntime, request: Request): Promise<void> {
  const session = requireString(request.params, "session");
  const requestId = requireString(request.params, "request");
  const client = await runtime.client();
  const pending = runtime.pending.get(requestId);
  if (!pending) throw businessError(`request \`${requestId}\` is not pending`, { session });
  // 子代理的请求挂在父会话上，前端发回来的 session 是父会话。
  if (pending.root !== session) throw businessError(`request \`${requestId}\` belongs to another session`, { session });

  if (pending.kind === "permission") {
    const decision = permissionDecision(request.params.value);
    try {
      await client.permission.reply({ sessionID: pending.session, requestID: requestId, decision });
    } catch (error) {
      throw apiFailure(error, session);
    }
    settle(runtime, pending, requestId, {
      kind: "request_resolved",
      session: pending.root,
      request: requestId,
      value: decision,
    });
    runtime.writer.send(response(request.id, null));
    return;
  }

  const answer = buildFormAnswer(pending.form, request.params.value);
  try {
    await client.session.form.reply({
      sessionID: pending.session,
      formID: pending.form.id,
      answer,
    });
  } catch (error) {
    throw apiFailure(error, session);
  }
  settle(runtime, pending, requestId, {
    kind: "request_resolved",
    session: pending.root,
    request: requestId,
    value: request.params.value,
  });
  runtime.writer.send(response(request.id, null));
}

export async function uiDismiss(runtime: AdapterRuntime, request: Request): Promise<void> {
  const session = requireString(request.params, "session");
  const requestId = requireString(request.params, "request");
  const client = await runtime.client();
  const pending = runtime.pending.get(requestId);
  if (!pending) throw businessError(`request \`${requestId}\` is not pending`, { session });
  if (pending.root !== session) throw businessError(`request \`${requestId}\` belongs to another session`, { session });

  if (pending.kind === "permission") {
    try {
      await client.permission.reply({ sessionID: pending.session, requestID: requestId, decision: "reject" });
    } catch (error) {
      throw apiFailure(error, session);
    }
    settle(runtime, pending, requestId, {
      kind: "request_resolved",
      session: pending.root,
      request: requestId,
      value: "reject",
    });
    runtime.writer.send(response(request.id, null));
    return;
  }

  pending.dismissing = true;
  try {
    await client.session.form.cancel({ sessionID: pending.session, formID: pending.form.id });
  } catch (error) {
    pending.dismissing = false;
    throw apiFailure(error, session);
  }
  settle(runtime, pending, requestId, {
    kind: "request_cancelled",
    session: pending.root,
    request: requestId,
    reason: "dismissed",
  });
  runtime.writer.send(response(request.id, null));
}

export const uiHandlers = {
  "ui.response": uiResponse,
  "ui.dismiss": uiDismiss,
};
