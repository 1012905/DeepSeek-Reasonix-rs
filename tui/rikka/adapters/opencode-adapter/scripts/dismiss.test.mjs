import test from "node:test";
import assert from "node:assert/strict";
import { uiDismiss } from "../dist/rpc/ui.js";

function harness(pending) {
  const events = [];
  const frames = [];
  const calls = [];
  const store = {
    ensure: (id) => ({ id }),
    emit: (_state, event) => events.push(event),
    meta: (state) => ({ id: state.id, status: "working" }),
  };
  const runtime = {
    pending: new Map([["req_1", pending]]),
    writer: { send: (frame) => frames.push(frame) },
    store,
    restoreStatus: (state) => calls.push(["restore", state.id]),
    client: async () => ({
      permission: {
        reply: async (args) => calls.push(["permission.reply", args]),
      },
      session: {
        form: {
          cancel: async (args) => calls.push(["form.cancel", args]),
        },
      },
    }),
  };
  return { runtime, events, frames, calls };
}

const rpc = { id: "rpc_1", params: { session: "ses_parent", request: "req_1" } };

test("a dismissed permission is rejected through opencode", async () => {
  const { runtime, events, frames, calls } = harness({
    kind: "permission",
    root: "ses_parent",
    session: "ses_child",
  });

  await uiDismiss(runtime, rpc);

  assert.deepEqual(calls[0], [
    "permission.reply",
    { sessionID: "ses_child", requestID: "req_1", decision: "reject" },
  ]);
  assert.equal(runtime.pending.has("req_1"), false);
  assert.deepEqual(events[0], {
    kind: "request_resolved",
    session: "ses_parent",
    request: "req_1",
    value: "reject",
  });
  assert.deepEqual(frames, [{ jsonrpc: "2.0", id: "rpc_1", result: null }]);
});

test("a dismissed form is cancelled through opencode", async () => {
  const { runtime, events, frames, calls } = harness({
    kind: "form",
    root: "ses_parent",
    session: "ses_child",
    form: { id: "frm_1" },
  });

  await uiDismiss(runtime, rpc);

  assert.deepEqual(calls[0], ["form.cancel", { sessionID: "ses_child", formID: "frm_1" }]);
  assert.equal(runtime.pending.has("req_1"), false);
  assert.deepEqual(events[0], {
    kind: "request_cancelled",
    session: "ses_parent",
    request: "req_1",
    reason: "dismissed",
  });
  assert.deepEqual(frames, [{ jsonrpc: "2.0", id: "rpc_1", result: null }]);
});

test("a form.cancelled event that wins the race is not emitted twice", async () => {
  const pending = {
    kind: "form",
    root: "ses_parent",
    session: "ses_child",
    form: { id: "frm_1" },
  };
  const { runtime, events, calls } = harness(pending);
  runtime.client = async () => ({
    session: {
      form: {
        cancel: async (args) => {
          calls.push(["form.cancel", args]);
          runtime.pending.delete("req_1");
          events.push({
            kind: "request_cancelled",
            session: "ses_parent",
            request: "req_1",
            reason: pending.dismissing ? "dismissed" : "superseded",
          });
        },
      },
    },
  });

  await uiDismiss(runtime, rpc);

  assert.equal(pending.dismissing, true);
  assert.equal(events.length, 1);
  assert.equal(events[0].reason, "dismissed");
});
