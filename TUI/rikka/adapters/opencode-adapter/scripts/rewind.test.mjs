import test from "node:test";
import assert from "node:assert/strict";
import { SessionStore } from "../dist/sessions/store.js";
import { sessionRewind } from "../dist/rpc/session.js";

function harness() {
  const sent = [];
  const responses = [];
  const store = new SessionStore(
    {
      sendEvent(envelope) {
        sent.push(envelope);
      },
      sendGlobal() {},
    },
    () => {},
  );
  const state = store.ensure("s-1");
  state.hydrated = true;
  state.status = "idle";

  const calls = [];
  const client = {
    session: {
      revert: {
        stage: async (input) => {
          calls.push(["stage", input]);
          return { messageID: input.messageID };
        },
        commit: async (input) => {
          calls.push(["commit", input]);
        },
        clear: async (input) => {
          calls.push(["clear", input]);
        },
      },
      get: async () => ({ id: "s-1", title: "S", time: { updated: 1000 } }),
    },
  };
  const runtime = {
    store,
    deleted: new Set(),
    active: new Set(),
    rewinds: new Set(),
    compactions: new Map(),
    client: async () => client,
    hydrateSession: async () => {},
    refreshActive: async () => new Set(),
    refreshInfo: async () => {},
    restoreStatus: (sessionState) => {
      sessionState.status = sessionState.activeTurn === undefined ? "idle" : "working";
    },
    emitStatusFields: () => {},
    hasPending: () => false,
    log: () => {},
    writer: {
      send(message) {
        responses.push(message);
      },
    },
  };
  return { runtime, state, sent, responses, calls };
}

function seed(store, state, turn, text = "hi") {
  store.emit(state, { kind: "session_updated", meta: store.meta(state) }, false);
  store.emit(state, { kind: "turn_started", session: state.id, turn }, false);
  store.emit(
    state,
    { kind: "user_message", session: state.id, turn, text, delivery: "steer" },
    false,
  );
  store.emit(
    state,
    {
      kind: "content_delta",
      session: state.id,
      turn,
      seq: 1,
      block: { kind: "text", text: "answer" },
    },
    false,
  );
  store.emit(state, { kind: "turn_completed", session: state.id, turn }, false);
}

function eventTurns(state) {
  return state.replay
    .map((entry) =>
      entry.event.kind === "turn_started" ||
      entry.event.kind === "user_message" ||
      entry.event.kind === "content_delta" ||
      entry.event.kind === "turn_completed" ||
      entry.event.kind === "turn_failed"
        ? entry.event.turn
        : undefined,
    )
    .filter((turn) => turn !== undefined);
}

test("rewind stages without files, commits, trims replay and sends the event", async () => {
  const { runtime, state, sent, responses, calls } = harness();
  seed(runtime.store, state, "t-1", "first");
  seed(runtime.store, state, "t-2", "second");
  state.turnUsage = { input_tokens: 3, output_tokens: 4 };
  state.paused = true;
  state.queued.push({ seq: 1, event: { kind: "content_delta" } });
  state.emittedPromptIds.add("inbox-1");
  state.inboxItems.set("inbox-1", { text: "old", delivery: "steer" });
  state.streamed.add("m-1");
  state.reasoningStarted.set("seg-1", 10);
  state.reasoningSegments.set("m-1", "seg-1");
  state.messageTurns.set("m-1", "t-2");
  state.toolCalls.set("call-1", { name: "read", input: {} });
  state.interruptTarget = { turn: "t-2", message: "old" };

  await sessionRewind(runtime, { id: 7, params: { session: "s-1", at: "t-2" } });

  assert.deepEqual(calls, [
    ["stage", { sessionID: "s-1", messageID: "t-2", files: false }],
    ["commit", { sessionID: "s-1" }],
  ]);
  assert.deepEqual(responses, [
    { jsonrpc: "2.0", id: 7, result: null },
  ]);
  assert.deepEqual(
    eventTurns(state),
    ["t-1", "t-1", "t-1", "t-1"],
    "at 这一轮及之后的 replay 必须全部消失",
  );
  assert.equal(state.activeTurn, undefined);
  assert.equal(state.turnUsage.input_tokens, 0);
  assert.equal(state.turnUsage.output_tokens, 0);
  assert.equal(state.paused, false);
  assert.equal(state.queued.length, 0);
  assert.equal(state.emittedPromptIds.size, 0);
  assert.equal(state.inboxItems.size, 0);
  assert.equal(state.streamed.size, 0);
  assert.equal(state.reasoningStarted.size, 0);
  assert.equal(state.reasoningSegments.size, 0);
  assert.equal(state.messageTurns.size, 0);
  assert.equal(state.toolCalls.size, 0);
  assert.equal(state.interruptTarget, undefined);

  const kinds = sent.map((entry) => entry.event.kind);
  assert.deepEqual(kinds, [
    "session_rewound",
    "notice",
    "session_updated",
    "todos",
    "subagents",
  ]);
  assert.deepEqual(sent[0].event, { kind: "session_rewound", session: "s-1", at: "t-2" });
  assert.equal(sent[1].event.code, "stream_rebuilt");
  assert.ok(
    !state.replay.some((entry) => entry.event.code === "stream_rebuilt"),
    "控制通知只发给在线前端，不进回放",
  );
  assert.equal(state.seq, state.replay.length, "replay 的 seq 必须重排成连续");
  state.replay.forEach((entry, index) => assert.equal(entry.seq, index + 1));
  const textDeltas = state.replay.filter((entry) => entry.event.kind === "content_delta");
  textDeltas.forEach((entry) => assert.equal(entry.event.seq, entry.seq, "inner seq 与 envelope 一致"));
});

test("a running session is rejected before touching opencode", async () => {
  const { runtime, state, calls } = harness();
  seed(runtime.store, state, "t-1");
  state.status = "working";

  await assert.rejects(
    sessionRewind(runtime, { id: 8, params: { session: "s-1", at: "t-1" } }),
    /session is running/,
  );
  assert.deepEqual(calls, []);
  assert.equal(runtime.rewinds.size, 0, "失败后要在途标记必须清掉");
});

test("an unknown turn is rejected before touching opencode", async () => {
  const { runtime, state, calls } = harness();
  seed(runtime.store, state, "t-1");

  await assert.rejects(
    sessionRewind(runtime, { id: 9, params: { session: "s-1", at: "t-2" } }),
    /unknown turn/,
  );
  assert.deepEqual(calls, []);
});

test("a turn without a user message is rejected", async () => {
  const { runtime, state, calls } = harness();
  runtime.store.emit(state, { kind: "turn_started", session: "s-1", turn: "t-1" }, false);
  runtime.store.emit(
    state,
    {
      kind: "content_delta",
      session: "s-1",
      turn: "t-1",
      seq: 1,
      block: { kind: "text", text: "assistant only" },
    },
    false,
  );

  await assert.rejects(
    sessionRewind(runtime, { id: 10, params: { session: "s-1", at: "t-1" } }),
    /has no user message/,
  );
  assert.deepEqual(calls, []);
});

test("an existing staged revert is rejected without staging another", async () => {
  const { runtime, state, calls } = harness();
  seed(runtime.store, state, "t-1");
  const client = await runtime.client();
  client.session.get = async () => ({
    id: "s-1",
    title: "S",
    time: { updated: 1000 },
    revert: { messageID: "t-1" },
  });

  await assert.rejects(
    sessionRewind(runtime, { id: 13, params: { session: "s-1", at: "t-1" } }),
    /already has a staged rewind/,
  );
  assert.deepEqual(calls, []);
});

test("a failed commit clears the staged revert and leaves history intact", async () => {
  const { runtime, state, calls, sent } = harness();
  seed(runtime.store, state, "t-1");
  seed(runtime.store, state, "t-2");
  const before = eventTurns(state);
  const commitClient = await runtime.client();
  commitClient.session.revert.commit = async (input) => {
    calls.push(["commit", input]);
    throw new Error("commit failed");
  };

  await assert.rejects(
    sessionRewind(runtime, { id: 11, params: { session: "s-1", at: "t-2" } }),
    /commit failed/,
  );
  assert.deepEqual(calls, [
    ["stage", { sessionID: "s-1", messageID: "t-2", files: false }],
    ["commit", { sessionID: "s-1" }],
    ["clear", { sessionID: "s-1" }],
  ]);
  assert.deepEqual(eventTurns(state), before, "提交失败不能裁 replay");
  assert.equal(
    sent.some((entry) => entry.event.kind === "session_rewound"),
    false,
    "提交失败不能发回退事件",
  );
});

test("a failed stage does not try to clear", async () => {
  const { runtime, state, calls } = harness();
  seed(runtime.store, state, "t-1");
  const client = await runtime.client();
  client.session.revert.stage = async (input) => {
    calls.push(["stage", input]);
    throw new Error("stage failed");
  };

  await assert.rejects(
    sessionRewind(runtime, { id: 12, params: { session: "s-1", at: "t-1" } }),
    /stage failed/,
  );
  assert.deepEqual(calls, [["stage", { sessionID: "s-1", messageID: "t-1", files: false }]]);
});
