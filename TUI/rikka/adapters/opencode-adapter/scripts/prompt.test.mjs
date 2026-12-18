import test from "node:test";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { BlobStore } from "../dist/blobs.js";
import { SessionStore } from "../dist/sessions/store.js";
import { interrupt, prompt, skillInvoke } from "../dist/rpc/prompt.js";
import { noticeEventHandlers } from "../dist/events/notices.js";
import { sessionEventHandlers } from "../dist/events/session.js";
import { streamEventHandlers } from "../dist/events/stream.js";

const sha256 = (bytes) => createHash("sha256").update(bytes).digest("hex");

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
  let during;
  const cancelled = [];
  const inbox = [];
  const client = {
    skill: {
      list: async () => ({ data: [{ id: "sk-1", name: "review" }] }),
    },
    session: {
      prompt: async (input) => {
        if (during) during(input);
        return { id: "msg-1" };
      },
      interrupt: async () => {},
      inbox: {
        list: async () => [...inbox],
        cancel: async ({ inboxID }) => {
          cancelled.push(inboxID);
        },
      },
    },
  };
  const runtime = {
    store,
    active: new Set(),
    deleted: new Set(),
    blobs: new BlobStore(),
    client: async () => client,
    hydrateSession: async () => {},
    refreshInfo: async () => {},
    cancelPending: async () => {},
    emitStatusFields: () => {},
    log: () => {},
    writer: {
      send(message) {
        responses.push(message);
      },
    },
  };
  const event = (kind, data = {}) => {
    const handler = noticeEventHandlers[kind] ?? sessionEventHandlers[kind] ?? streamEventHandlers[kind];
    return handler({ runtime, session: "s-1", state, client: {}, event: { created: 1000 }, data });
  };
  return {
    runtime,
    state,
    sent,
    responses,
    event,
    cancelled,
    inbox,
    setDuring(fn) {
      during = fn;
    },
  };
}

const userMessages = (sent) => sent.map((entry) => entry.event).filter((event) => event.kind === "user_message");
const eventKinds = (sent) => sent.map((entry) => entry.event.kind);

function enqueue(h, text) {
  h.event("session.inbox.enqueued", {
    inboxID: "msg-1",
    item: { type: "user", delivery: "steer", payload: { text } },
  });
}

test("a prompt echoes once when the response comes first", async () => {
  const h = harness();
  await prompt(h.runtime, { id: 1, params: { session: "s-1", text: "hello", delivery: "steer" } });
  assert.equal(userMessages(h.sent).length, 1);
  assert.equal(userMessages(h.sent)[0].turn, "msg-1");
  assert.equal(h.state.activeTurn, "msg-1");

  enqueue(h, "hello");
  h.event("session.inbox.delivered", { inboxID: "msg-1" });
  assert.equal(userMessages(h.sent).length, 1, "投递事件不能补发第二条");
  assert.equal(h.state.emittedPromptIds.size, 0);
});

test("a prompt echoes once when the delivery comes first", async () => {
  const h = harness();
  h.setDuring((input) => {
    enqueue(h, input.text);
    h.event("session.inbox.delivered", { inboxID: "msg-1" });
  });
  await prompt(h.runtime, { id: 1, params: { session: "s-1", text: "hello", delivery: "steer" } });
  assert.equal(userMessages(h.sent).length, 1);
  assert.equal(userMessages(h.sent)[0].turn, "msg-1");
  assert.equal(h.state.activeTurn, "msg-1");
  assert.equal(eventKinds(h.sent).filter((kind) => kind === "turn_started").length, 1);
  assert.equal(h.state.emittedPromptIds.size, 0);
});

test("a steer delivered before the response stays in the running turn", async () => {
  const h = harness();
  h.state.activeTurn = "t-0";
  h.state.status = "working";
  h.setDuring((input) => {
    enqueue(h, input.text);
    h.event("session.inbox.delivered", { inboxID: "msg-1" });
  });
  await prompt(h.runtime, { id: 1, params: { session: "s-1", text: "hello", delivery: "steer" } });
  assert.equal(userMessages(h.sent).length, 1);
  assert.equal(userMessages(h.sent)[0].turn, "t-0");
  assert.equal(h.state.activeTurn, "t-0");
  assert.equal(h.responses[0].result.turn, "t-0");
});

test("a steer whose turn ended while waiting is left to the delivery", async () => {
  const h = harness();
  h.state.activeTurn = "t-0";
  h.state.status = "working";
  h.setDuring((input) => {
    enqueue(h, input.text);
    h.event("session.execution.succeeded");
  });
  await prompt(h.runtime, { id: 1, params: { session: "s-1", text: "hello", delivery: "steer" } });
  assert.equal(userMessages(h.sent).length, 0, "旧回合已经关掉，回显不能抢跑");

  h.event("session.inbox.delivered", { inboxID: "msg-1" });
  assert.equal(userMessages(h.sent).length, 1);
  assert.equal(userMessages(h.sent)[0].turn, "msg-1");
  assert.equal(h.state.activeTurn, "msg-1");
});

test("an execution start does not open a turn of its own", () => {
  const h = harness();
  h.event("session.execution.started", { execution: { id: "exec-1" } });
  assert.equal(h.state.activeTurn, undefined);
  assert.equal(eventKinds(h.sent).filter((kind) => kind === "turn_started").length, 0);
});

test("a synthetic goal item opens a turn and lands as an injection", () => {
  const h = harness();
  const text = "A goal is now active for this session.";
  h.event("session.inbox.enqueued", {
    inboxID: "msg-9",
    item: {
      type: "synthetic",
      delivery: "steer",
      payload: { text, description: "Goal: 1+1", metadata: { source: "goal" } },
    },
  });
  h.event("session.inbox.delivered", { inboxID: "msg-9" });

  assert.equal(userMessages(h.sent).length, 0, "合成项不是用户消息");
  assert.equal(h.state.activeTurn, "msg-9");
  assert.equal(eventKinds(h.sent).filter((kind) => kind === "turn_started").length, 1);
  const contexts = h.sent
    .map((entry) => entry.event)
    .filter((entry) => entry.kind === "content_delta" && entry.block.kind === "context");
  assert.equal(contexts.length, 1);
  assert.equal(contexts[0].turn, "msg-9");
  assert.equal(contexts[0].block.source, "goal");
  assert.equal(contexts[0].block.text, text);
});

test("content frames after a goal continuation reach its turn", () => {
  const h = harness();
  h.event("session.inbox.enqueued", {
    inboxID: "msg-9",
    item: { type: "synthetic", delivery: "steer", payload: { text: "keep going", metadata: { source: "goal" } } },
  });
  h.event("session.inbox.delivered", { inboxID: "msg-9" });
  h.event("session.step.started", { assistantMessageID: "msg-a" });
  h.event("session.text.delta", { assistantMessageID: "msg-a", delta: "1 + 1 = 2" });

  const texts = h.sent
    .map((entry) => entry.event)
    .filter((entry) => entry.kind === "content_delta" && entry.block.kind === "text");
  assert.equal(texts.length, 1, "续跑的文字帧不能被丢掉");
  assert.equal(texts[0].turn, "msg-9");
  assert.equal(texts[0].block.text, "1 + 1 = 2");
});

test("a goal continuation closes the previous turn before opening its own", () => {
  const h = harness();
  h.state.activeTurn = "msg-0";
  h.event("session.inbox.enqueued", {
    inboxID: "msg-9",
    item: { type: "synthetic", delivery: "steer", payload: { text: "keep going", metadata: { source: "goal" } } },
  });
  h.event("session.inbox.delivered", { inboxID: "msg-9" });

  const completed = h.sent.map((entry) => entry.event).filter((entry) => entry.kind === "turn_completed");
  assert.equal(completed.length, 1);
  assert.equal(completed[0].turn, "msg-0");
  assert.equal(h.state.activeTurn, "msg-9");
});

const png = Buffer.from([0x89, 0x50, 0x4e, 0x47, 1, 2, 3, 4]);

function upload(blobs, id, name) {
  const ref = {
    id,
    mime: "image/png",
    size: png.length,
    sha256: sha256(png),
    ...(name === undefined ? {} : { name }),
  };
  const result = blobs.putChunk("s-1", {
    session: "s-1",
    blob: id,
    ...ref,
    offset: 0,
    bytes_b64: png.toString("base64"),
  });
  assert.deepEqual(result, {});
  return ref;
}

test("a prompt hands uploaded attachments to opencode as inline files", async () => {
  const h = harness();
  const ref = upload(h.runtime.blobs, "up-1", "shot.png");
  let input;
  h.setDuring((value) => {
    input = value;
  });
  await prompt(h.runtime, {
    id: 1,
    params: { session: "s-1", text: "看图", delivery: "steer", attachments: [ref] },
  });
  assert.equal(input.files.length, 1);
  assert.equal(input.files[0].uri, `data:image/png;base64,${png.toString("base64")}`);
  assert.deepEqual(input.files[0].source, { type: "inline" });
  assert.equal(input.files[0].name, "shot.png");
  assert.deepEqual(userMessages(h.sent)[0].attachments, [ref]);
});

test("a prompt without attachments sends no files", async () => {
  const h = harness();
  let input;
  h.setDuring((value) => {
    input = value;
  });
  await prompt(h.runtime, { id: 1, params: { session: "s-1", text: "hi", delivery: "steer" } });
  assert.equal("files" in input, false);
  assert.equal("attachments" in userMessages(h.sent)[0], false);
});

test("a prompt with an attachment that was never uploaded is rejected", async () => {
  const h = harness();
  let called = false;
  h.setDuring(() => {
    called = true;
  });
  await assert.rejects(
    prompt(h.runtime, {
      id: 1,
      params: {
        session: "s-1",
        text: "看图",
        delivery: "steer",
        attachments: [{ id: "up-x", mime: "image/png", size: 4, sha256: "00" }],
      },
    }),
    /was not uploaded/,
  );
  assert.equal(called, false, "字节没到时不能把消息交给 opencode");
});

test("the delivery echo carries the prompt attachments", async () => {
  const h = harness();
  const ref = upload(h.runtime.blobs, "up-2");
  h.setDuring((input) => {
    enqueue(h, input.text);
    h.event("session.inbox.delivered", { inboxID: "msg-1" });
  });
  await prompt(h.runtime, {
    id: 1,
    params: { session: "s-1", text: "看图", delivery: "steer", attachments: [ref] },
  });
  assert.equal(userMessages(h.sent).length, 1);
  assert.deepEqual(userMessages(h.sent)[0].attachments, [ref]);
});

test("a queued prompt echoes its attachments when delivered later", async () => {
  const h = harness();
  h.state.activeTurn = "msg-0";
  h.state.status = "working";
  const ref = upload(h.runtime.blobs, "up-3");
  h.setDuring((input) => enqueue(h, input.text));
  await prompt(h.runtime, {
    id: 1,
    params: { session: "s-1", text: "看图", delivery: "follow_up", attachments: [ref] },
  });
  assert.equal(userMessages(h.sent).length, 0, "排队时先不回显");

  h.event("session.inbox.delivered", { inboxID: "msg-1" });
  assert.equal(userMessages(h.sent).length, 1);
  assert.deepEqual(userMessages(h.sent)[0].attachments, [ref]);
});

test("a skill-only invoke echoes the skill name with an empty task", async () => {
  const h = harness();
  await skillInvoke(h.runtime, {
    id: 1,
    params: { session: "s-1", skill: "review", text: "", delivery: "steer" },
  });
  const users = userMessages(h.sent);
  assert.equal(users.length, 1);
  assert.equal(users[0].text, "");
  assert.deepEqual(users[0].skills, ["review"]);
});

test("a skill invoke with a task echoes the task and the skill name", async () => {
  const h = harness();
  await skillInvoke(h.runtime, {
    id: 1,
    params: { session: "s-1", skill: "review", text: "看看这次改动", delivery: "steer" },
  });
  const users = userMessages(h.sent);
  assert.equal(users.length, 1);
  assert.equal(users[0].text, "看看这次改动");
  assert.deepEqual(users[0].skills, ["review"]);
});

test("a skill-only invoke echoes once when the delivery comes first", async () => {
  const h = harness();
  h.setDuring(() => {
    h.event("session.inbox.enqueued", {
      inboxID: "msg-1",
      item: {
        type: "user",
        delivery: "steer",
        payload: { text: "", skills: [{ id: "sk-1", name: "review" }] },
      },
    });
    h.event("session.inbox.delivered", { inboxID: "msg-1" });
  });
  await skillInvoke(h.runtime, {
    id: 1,
    params: { session: "s-1", skill: "review", text: "", delivery: "steer" },
  });
  const users = userMessages(h.sent);
  assert.equal(users.length, 1, "本地回显与投递事件只发一条");
  assert.equal(users[0].text, "");
  assert.deepEqual(users[0].skills, ["review"]);
  assert.equal(h.state.emittedPromptIds.size, 0);
});

test("a queued skill invoke echoes the skill when delivered later", async () => {
  const h = harness();
  h.state.activeTurn = "msg-0";
  h.state.status = "working";
  await skillInvoke(h.runtime, {
    id: 1,
    params: { session: "s-1", skill: "review", text: "看看", delivery: "follow_up" },
  });
  assert.equal(userMessages(h.sent).length, 0, "排队时先不回显");
  h.event("session.inbox.enqueued", {
    inboxID: "msg-1",
    item: {
      type: "user",
      delivery: "queue",
      payload: { text: "看看", skills: [{ id: "sk-1", name: "review" }] },
    },
  });
  h.event("session.inbox.delivered", { inboxID: "msg-1" });
  const users = userMessages(h.sent);
  assert.equal(users.length, 1);
  assert.equal(users[0].text, "看看");
  assert.deepEqual(users[0].skills, ["review"]);
});

test("interrupt clears queued items unless keep_queue is set", async () => {
  const h = harness();
  h.state.activeTurn = "t-0";
  h.state.status = "working";
  h.inbox.push(
    { id: "inbox-1", delivery: "queue" },
    { id: "inbox-2", delivery: "steer" },
  );

  await interrupt(h.runtime, { id: 1, params: { session: "s-1" } });
  assert.deepEqual(h.cancelled, ["inbox-1"], "只清排队项，steer 留给服务端处理");

  h.cancelled.length = 0;
  await interrupt(h.runtime, { id: 2, params: { session: "s-1", keep_queue: true } });
  assert.deepEqual(h.cancelled, [], "keep_queue 不动 inbox");
  assert.equal(h.responses.length, 2);
  assert.equal(h.state.activeTurn, undefined);
});
