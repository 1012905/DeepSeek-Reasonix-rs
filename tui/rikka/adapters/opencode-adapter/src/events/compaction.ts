import { mapErrorCode } from "../opencode/errors.js";
import type { EventHandler } from "./context.js";

export const compactionEventHandlers: Record<string, EventHandler> = {
  "session.compaction.started": ({ runtime, session, state, data, event }) => {
    const id = String(data.inputID ?? event.id ?? `compaction-${event.created ?? Date.now()}`);
    runtime.compactions.set(session, id);
    runtime.store.emit(state, {
      kind: "compaction",
      session,
      compaction: { id, reason: compactionReason(data.reason), status: "running" },
    });
  },

  "session.compaction.ended": ({ runtime, session, state, data, event }) => {
    const id = runtime.compactions.get(session) ?? String(data.inputID ?? event.id ?? "compaction");
    runtime.compactions.delete(session);
    const summary = typeof data.text === "string" && data.text.length > 0 ? data.text : undefined;
    runtime.store.emit(state, {
      kind: "compaction",
      session,
      compaction: {
        id,
        reason: compactionReason(data.reason),
        status: "completed",
        ...(summary === undefined ? {} : { summary }),
      },
    });
  },

  "session.compaction.failed": ({ runtime, session, state, data, event }) => {
    const id = runtime.compactions.get(session) ?? String(data.inputID ?? event.id ?? "compaction");
    runtime.compactions.delete(session);
    runtime.store.emit(state, {
      kind: "compaction",
      session,
      compaction: {
        id,
        reason: compactionReason(data.reason),
        status: "failed",
        error: {
          code: mapErrorCode(data.error),
          message: String(data.error?.message ?? "compaction failed"),
          retryable: false,
          session,
        },
      },
    });
  },
};

function compactionReason(value: unknown): "manual" | "auto" {
  return value === "auto" ? "auto" : "manual";
}
