import test from "node:test";
import assert from "node:assert/strict";
import { BlobStore } from "../dist/blobs.js";
import { SessionStore } from "../dist/sessions/store.js";
import { streamEventHandlers } from "../dist/events/stream.js";

function harness() {
  const store = new SessionStore({ sendEvent() {}, sendGlobal() {} }, () => {});
  const state = store.ensure("s-1");
  // 实时帧按助手消息认回合；这里只关心工具块，直接把归属钉住
  state.messageTurns.set("a-1", "t-1");
  const runtime = { store, blobs: new BlobStore() };
  return { state, runtime };
}

const emit = (type, context) => streamEventHandlers[type](context);

const blocksOf = (state) =>
  state.replay
    .map((entry) => entry.event)
    .filter((event) => event.kind === "content_delta")
    .map((event) => event.block);

const started = (runtime, state, name) =>
  emit("session.tool.input.started", {
    runtime,
    state,
    data: { assistantMessageID: "a-1", id: "call-1", name },
  });

const called = (runtime, state, input) =>
  emit("session.tool.called", {
    runtime,
    state,
    data: { assistantMessageID: "a-1", id: "call-1", input },
  });

test("the live tool call keeps the name that only the input frame carries", () => {
  const { state, runtime } = harness();
  started(runtime, state, "glob");
  called(runtime, state, { pattern: "docs/*.md" });

  const call = blocksOf(state).find((block) => block.kind === "tool_call");
  assert.equal(call.name, "glob");
  assert.equal(call.key_field, "pattern");
  assert.equal(call.arguments, '{"pattern":"docs/*.md"}');
});

test("a live read result still attaches its file content under the call", async () => {
  const { state, runtime } = harness();
  started(runtime, state, "read");
  called(runtime, state, { path: "docs/INDEX.md" });
  await emit("session.tool.success", {
    runtime,
    state,
    data: {
      assistantMessageID: "a-1",
      id: "call-1",
      content: [{ type: "text", text: "Read file docs/INDEX.md, lines 1-2\n1: # 索引\n2: 正文" }],
    },
  });

  const content = blocksOf(state).find((block) => block.kind === "file_content");
  assert.equal(content.call_id, "call-1");
  assert.equal(content.path, "docs/INDEX.md");
  assert.equal(content.text, "# 索引\n正文");
});

test("a subagent call takes its description as the key field", () => {
  const { state, runtime } = harness();
  started(runtime, state, "subagent");
  called(runtime, state, {
    agent: "general",
    description: "Inspect the adapter",
    prompt: "Read the adapter source and report the flow.",
  });

  const call = blocksOf(state).find((block) => block.kind === "tool_call");
  assert.equal(call.key_field, "description");
});

test("a call that missed its input frame still gets a name", () => {
  const { state, runtime } = harness();
  called(runtime, state, { command: "ls" });

  const call = blocksOf(state).find((block) => block.kind === "tool_call");
  assert.equal(call.name, "tool");
});
