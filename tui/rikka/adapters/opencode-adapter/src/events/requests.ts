import type { FormInfo, PermissionRequest } from "@opencode/client";
import { mapForm, permissionRequest, type MappedForm } from "../forms/index.js";
import type { EventHandler } from "./context.js";

export const requestEventHandlers: Record<string, EventHandler> = {
  "permission.asked": ({ runtime, session, state, data }) => {
    const permission = data as PermissionRequest;
    if (runtime.pending.has(permission.id)) return;
    runtime.pending.set(permission.id, { kind: "permission", session, root: state.id, request: permission });
    runtime.store.emit(state, { kind: "request", session: state.id, request: permissionRequest(permission) });
    runtime.store.setStatus(state, "waiting");
    runtime.store.emit(state, { kind: "session_updated", meta: runtime.store.meta(state) });
  },

  "permission.replied": ({ runtime, state, data }) => {
    const requestId = String(data.requestID ?? "");
    const pending = runtime.pending.get(requestId);
    if (!pending || pending.kind !== "permission") return;
    runtime.pending.delete(requestId);
    runtime.store.emit(state, {
      kind: "request_resolved",
      session: state.id,
      request: requestId,
      value: data.reply ?? null,
    });
    runtime.restoreStatus(state);
    runtime.store.emit(state, { kind: "session_updated", meta: runtime.store.meta(state) });
  },

  "form.created": ({ runtime, session, state, data }) => {
    const form = data.form as FormInfo;
    if (!form || (typeof form.sessionID === "string" && form.sessionID === "global")) {
      runtime.store.emitGlobal({
        kind: "notice",
        code: "opencode.form",
        params: { text: `global form ${String(form?.id ?? "")}` },
      });
      return;
    }
    if (runtime.pending.has(form.id)) return;
    let mapped: MappedForm;
    try {
      mapped = mapForm(form);
    } catch (error) {
      runtime.store.emit(state, {
        kind: "notice",
        session: state.id,
        code: "opencode.form",
        params: { error: String(error) },
      });
      return;
    }
    runtime.pending.set(form.id, { kind: "form", session, root: state.id, form: mapped });
    runtime.store.emit(state, { kind: "request", session: state.id, request: mapped.request });
    runtime.store.setStatus(state, "waiting");
    runtime.store.emit(state, { kind: "session_updated", meta: runtime.store.meta(state) });
  },

  "form.replied": ({ runtime, state, data }) => {
    const requestId = String(data.id ?? "");
    const pending = runtime.pending.get(requestId);
    if (!pending || pending.kind !== "form") return;
    runtime.pending.delete(requestId);
    runtime.store.emit(state, {
      kind: "request_resolved",
      session: state.id,
      request: requestId,
      value: data.answer ?? null,
    });
    runtime.restoreStatus(state);
    runtime.store.emit(state, { kind: "session_updated", meta: runtime.store.meta(state) });
  },

  "form.cancelled": ({ runtime, state, data }) => {
    const requestId = String(data.id ?? "");
    const pending = runtime.pending.get(requestId);
    if (!pending || pending.kind !== "form") return;
    runtime.pending.delete(requestId);
    runtime.store.emit(state, {
      kind: "request_cancelled",
      session: state.id,
      request: requestId,
      reason: pending.dismissing ? "dismissed" : "superseded",
    });
    runtime.restoreStatus(state);
    runtime.store.emit(state, { kind: "session_updated", meta: runtime.store.meta(state) });
  },
};
