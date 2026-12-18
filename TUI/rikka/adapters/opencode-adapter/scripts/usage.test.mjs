import test from "node:test";
import assert from "node:assert/strict";
import { AdapterRuntime } from "../dist/runtime.js";
import { sessionEventHandlers } from "../dist/events/session.js";
import { sessionCreate } from "../dist/rpc/session.js";
import { addUsage, zeroUsage } from "../dist/sessions/usage.js";

test("usage splits input into cache hits and misses", () => {
  const usage = zeroUsage();
  addUsage(usage, {
    input: 100,
    output: 20,
    reasoning: 5,
    cache: { read: 300, write: 40 },
  });

  assert.equal(usage.input_tokens, 440);
  assert.equal(usage.cache_hit_tokens, 300);
  assert.equal(usage.cache_miss_tokens, 140);
  assert.equal(usage.output_tokens, 25);
});

function runtimeWith(client) {
  const sent = [];
  const runtime = new AdapterRuntime({
    writer: { send: (message) => sent.push(message) },
    log: () => {},
    client: async () => client,
  });
  return { runtime, sent };
}

function events(sent) {
  return sent
    .filter((message) => message.method === "event")
    .map((message) => message.params?.event)
    .filter((event) => event !== undefined);
}

test("sessionCreate declares the usage mode even when session.created won the race", async () => {
  const client = {
    session: {
      create: async () => ({ id: "s-1", title: "", time: { updated: 0 } }),
    },
  };
  const { runtime, sent } = runtimeWith(client);
  // 事件流先到：session.created 已经把 createdEmitted 置位，create 不能再跳过口径
  runtime.store.ensure("s-1").createdEmitted = true;

  await sessionCreate(runtime, {
    id: 1,
    method: "session/create",
    params: { cwd: "/tmp", model: "test/model" },
  });

  assert.ok(
    events(sent).some((event) => event.kind === "status_usage" && event.mode === "accumulate"),
    "新建会话必须声明 accumulate 口径",
  );
});

test("session.created declares the usage mode when it creates the session", async () => {
  const { runtime, sent } = runtimeWith({});
  runtime.fetchSessionInfo = async () => ({ id: "s-2", title: "", time: { updated: 0 } });
  runtime.refreshContextLimit = async () => {};
  const state = runtime.store.ensure("s-2");

  await sessionEventHandlers["session.created"]({
    runtime,
    session: "s-2",
    state,
    client: {},
    data: {},
    event: { created: 0 },
  });

  assert.ok(
    events(sent).some((event) => event.kind === "status_usage" && event.mode === "accumulate"),
    "事件流先建会话时也要声明 accumulate 口径",
  );
});
