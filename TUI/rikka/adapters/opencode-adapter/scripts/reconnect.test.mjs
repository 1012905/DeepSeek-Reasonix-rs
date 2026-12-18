import test from "node:test";
import assert from "node:assert/strict";
import { AdapterRuntime } from "../dist/runtime.js";
import { OpenCodeConnection } from "../dist/opencode/connection.js";
import { needsRebuild } from "../dist/sessions/rebuild.js";

/** 手动推送的异步可迭代：模拟 SSE，`end()` 等同于服务端断开 */
function channel() {
  const queue = [];
  const waiters = [];
  let ended = false;
  const settle = () => {
    while (waiters.length > 0 && (queue.length > 0 || ended)) {
      const waiter = waiters.shift();
      if (queue.length > 0) waiter.resolve({ value: queue.shift(), done: false });
      else waiter.resolve({ value: undefined, done: true });
    }
  };
  return {
    put(value) {
      queue.push(value);
      settle();
    },
    end() {
      ended = true;
      settle();
    },
    [Symbol.asyncIterator]() {
      return {
        next() {
          if (queue.length > 0) return Promise.resolve({ value: queue.shift(), done: false });
          if (ended) return Promise.resolve({ value: undefined, done: true });
          return new Promise((resolve) => waiters.push({ resolve }));
        },
      };
    },
  };
}

async function waitFor(predicate, timeoutMs = 3000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (predicate()) return;
    await new Promise((resolve) => setTimeout(resolve, 5));
  }
  throw new Error("timed out waiting for condition");
}

test("connection reconnects after the stream dies and keeps ready() honest", async () => {
  const channels = [];
  const connected = [];
  const lost = [];
  const received = [];
  const connection = new OpenCodeConnection({
    log: () => {},
    onEvent: (event) => received.push(event.type),
    onConnected: (_client, reconnected) => connected.push(reconnected),
    onLost: (error) => lost.push(error),
    open: async () => {
      const stream = channel();
      channels.push(stream);
      return {
        client: { event: { subscribe: () => stream } },
        signal: new AbortController().signal,
        close: () => stream.end(),
      };
    },
  });

  connection.start();
  await waitFor(() => channels.length === 1);
  channels[0].put({ type: "server.connected" });
  const client = await connection.ready();
  assert.equal(typeof client.event.subscribe, "function");
  assert.deepEqual(connected, [false], "首连不算重连");

  // 事件流断掉：先报一次断连，之后的 ready() 立刻失败而不是干等
  channels[0].end();
  await waitFor(() => lost.length === 1);
  await assert.rejects(() => connection.ready(), /not connected/);

  // 退避后自己重连，重连成功要报 reconnected
  await waitFor(() => channels.length === 2);
  channels[1].put({ type: "server.connected" });
  await waitFor(() => connected.length === 2);
  assert.equal(connected[1], true, "第二次连上要报重连");
  assert.ok((await connection.ready()) !== undefined);

  channels[1].put({ type: "session.updated" });
  await waitFor(() => received.includes("session.updated"));
  await connection.close();
});

function fakeClient(messages) {
  return {
    session: {
      get: async () => ({ id: "s-1", title: "断线会话", time: { updated: 5000 } }),
      list: async () => ({ data: [] }),
      inbox: { list: async () => [] },
      form: { list: async () => [] },
    },
    message: { list: async () => ({ data: messages, cursor: {} }) },
    permission: { list: async () => [] },
  };
}

function runtimeWith(client, active = []) {
  const sent = [];
  const runtime = new AdapterRuntime({
    writer: { send: (message) => sent.push(message) },
    log: () => {},
    client: async () => client,
  });
  for (const id of active) runtime.active.add(id);
  return { runtime, sent };
}

const cutTurn = () => [
  { type: "user", id: "u-1", text: "跑一下" },
  {
    type: "assistant",
    id: "a-1",
    content: [{ type: "text", text: "做了一半" }],
    time: { created: 10 },
  },
];

test("rebuild restarts the replay and reports the cut turn as cancelled", async () => {
  const client = fakeClient(cutTurn());
  const { runtime, sent } = runtimeWith(client);
  const state = runtime.store.ensure("s-1");
  state.hydrated = true;
  state.status = "working";
  state.activeTurn = "u-1";
  state.seq = 42;
  state.replay = [{ seq: 42, event: { kind: "turn_started", session: "s-1", turn: "u-1" } }];

  await runtime.rebuildSession(client, state);

  assert.equal(state.replay[0].seq, 1, "重建后从 1 重排");
  assert.equal(state.seq, state.replay.length, "seq 跟着回放走");
  const kinds = state.replay.map((entry) => entry.event.kind);
  const failed = state.replay.find((entry) => entry.event.kind === "turn_failed");
  assert.ok(failed, "断掉的回合要收成失败");
  assert.equal(failed.event.turn, "u-1");
  assert.equal(failed.event.error.code, "cancelled");
  assert.equal(kinds.includes("turn_completed"), false, "断掉的回合不能当完成");
  assert.equal(state.activeTurn, undefined);
  assert.equal(state.status, "idle");

  const rebuilt = sent.filter((message) => message.params?.event?.code === "stream_rebuilt");
  assert.equal(rebuilt.length, 1);
  assert.equal(rebuilt[0].params.seq, 0, "控制信号不占序号");
  assert.equal(
    state.replay.some((entry) => entry.event.kind === "notice" && entry.event.code === "stream_rebuilt"),
    false,
    "控制信号不进回放",
  );
});

test("a turn opencode still runs is not reported as failed", async () => {
  const client = fakeClient(cutTurn());
  const { runtime } = runtimeWith(client, ["s-1"]);
  const state = runtime.store.ensure("s-1");
  state.hydrated = true;
  state.status = "working";
  state.activeTurn = "u-1";
  state.seq = 5;
  state.replay = [];

  await runtime.rebuildSession(client, state);

  const kinds = state.replay.map((entry) => entry.event.kind);
  assert.equal(kinds.includes("turn_failed"), false);
  assert.equal(state.activeTurn, "u-1", "还在跑的回合留在活动态");
  assert.equal(state.status, "working");
});

test("needsRebuild only picks sessions that can have moved", () => {
  const idle = { id: "s-1", status: "idle", activeTurn: undefined };
  assert.equal(needsRebuild(idle, { time: { updated: 100 } }, new Set(), 1000), false);
  assert.equal(needsRebuild(idle, { time: { updated: 1000 } }, new Set(), 1000), true);
  assert.equal(needsRebuild({ ...idle, status: "working" }, undefined, new Set(), 1000), true);
  assert.equal(needsRebuild({ ...idle, activeTurn: "u-1" }, undefined, new Set(), 1000), true);
  assert.equal(needsRebuild(idle, undefined, new Set(["s-1"]), 1000), true);
  assert.equal(needsRebuild(idle, undefined, new Set(), 1000), false, "不认识的会话不重建");
});
