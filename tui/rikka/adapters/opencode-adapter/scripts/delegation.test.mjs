//! 子代理归属：实时转发与回放重建要落到同一棵树上

import test from "node:test";
import assert from "node:assert/strict";
import { BlobStore } from "../dist/blobs.js";
import {
  bindChild,
  childSessionOf,
  forwardChildEvent,
  forwardsChildEvent,
} from "../dist/sessions/delegation.js";
import { hydrateSession } from "../dist/sessions/loader.js";
import { SessionStore } from "../dist/sessions/store.js";

const quiet = { sendEvent() {}, sendGlobal() {} };

function live() {
  const store = new SessionStore(quiet, () => {});
  const state = store.ensure("s-1");
  state.activeTurn = "t-1";
  const blobs = new BlobStore();
  return { store, state, blobs };
}

const blocksOf = (state) =>
  state.replay
    .map((entry) => entry.event)
    .filter((event) => event.kind === "content_delta")
    .map((event) => event.block);

test("child tool activity joins the parent card as a subtree", async () => {
  const { store, state, blobs } = live();
  state.toolCalls.set("call-1", {
    name: "subagent",
    input: { description: "探索桌面", subagent_type: "explore" },
  });

  await forwardChildEvent(store, state, blobs, "c-1", "session.created", {
    parentID: "s-1",
    agent: "explore",
    title: "探索桌面",
  });
  await forwardChildEvent(store, state, blobs, "c-1", "session.tool.input.started", {
    id: "ct-1",
    name: "read",
  });
  await forwardChildEvent(store, state, blobs, "c-1", "session.tool.called", {
    id: "ct-1",
    input: { path: "README.md" },
  });
  await forwardChildEvent(store, state, blobs, "c-1", "session.tool.success", {
    id: "ct-1",
    content: [{ type: "text", text: "正文" }],
    metadata: {},
  });

  const blocks = blocksOf(state);
  const declaration = blocks.find((block) => block.kind === "subagent");
  assert.ok(declaration, "子会话要先有声明块");
  assert.equal(declaration.id, "c-1");
  assert.equal(declaration.parent_call_id, "call-1", "声明指向发起它的调用");

  const delegated = blocks.filter((block) => block.kind === "delegated");
  assert.equal(delegated.length, 2, "调用与结果挂进子树");
  assert.ok(delegated.every((block) => block.delegate === "c-1"));

  const call = delegated.find((block) => block.block.kind === "tool_call");
  assert.equal(call.block.call_id, "ct-1");
  assert.equal(call.block.name, "read");
  assert.equal(call.block.key_field, "path");

  // 过程帧不属于子树：它改写父卡自己的折叠行
  const progress = blocks.find((block) => block.kind === "tool_progress");
  assert.equal(progress.call_id, "call-1");
  assert.equal(progress.text, "1. read README.md");

  const result = delegated.find((block) => block.block.kind === "tool_result");
  assert.equal(result.block.output, "正文");
});

test("a grandchild session is never forwarded", async () => {
  const { store, state, blobs } = live();
  state.toolCalls.set("call-1", { name: "subagent", input: { description: "x" } });
  await forwardChildEvent(store, state, blobs, "c-1", "session.created", { parentID: "s-1" });
  await forwardChildEvent(store, state, blobs, "gc-1", "session.created", { parentID: "c-1" });
  await forwardChildEvent(store, state, blobs, "gc-1", "session.tool.called", {
    id: "gt-1",
    input: {},
  });

  const delegated = blocksOf(state).filter((block) => block.kind === "delegated");
  assert.equal(delegated.length, 0, "孙代理的活动不上父会话的树");
});

test("a child without an in-flight call waits for the result metadata", async () => {
  const { store, state, blobs } = live();
  await forwardChildEvent(store, state, blobs, "c-9", "session.created", { parentID: "s-1" });
  await forwardChildEvent(store, state, blobs, "c-9", "session.tool.called", {
    id: "ct-9",
    input: {},
  });
  assert.equal(blocksOf(state).filter((block) => block.kind === "delegated").length, 0);

  state.toolCalls.set("call-9", { name: "subagent", input: {} });
  assert.equal(bindChild(store, state, "c-9", "call-9"), true);
  await forwardChildEvent(store, state, blobs, "c-9", "session.tool.input.started", {
    id: "ct-10",
    name: "list",
  });
  await forwardChildEvent(store, state, blobs, "c-9", "session.tool.called", {
    id: "ct-10",
    input: {},
  });
  const delegated = blocksOf(state).filter((block) => block.kind === "delegated");
  assert.equal(delegated.length, 1, "绑定之后的活动才挂得上");
  assert.ok(
    blocksOf(state).some((block) => block.kind === "tool_progress"),
    "父卡折叠行照样跟进度",
  );
});

test("the result metadata moves a child to the right card", async () => {
  const { store, state, blobs } = live();
  // 两次并行的 subagent 调用：子会话没带 agent 名，只能兜底到最近一个
  state.toolCalls.set("call-1", { name: "subagent", input: {} });
  state.toolCalls.set("call-2", { name: "subagent", input: {} });
  await forwardChildEvent(store, state, blobs, "c-3", "session.created", { parentID: "s-1" });
  assert.equal(state.children.get("c-3")?.callId, "call-2");

  // 结果 metadata 指回早先那个调用：改绑，声明以后发的为准
  assert.equal(bindChild(store, state, "c-3", "call-1"), true);
  assert.equal(state.children.get("c-3")?.callId, "call-1", "晚到的 metadata 能纠正兜底绑定");
  const declarations = blocksOf(state).filter((block) => block.kind === "subagent");
  assert.equal(declarations.at(-1).parent_call_id, "call-1");
});

test("only tool events and the declaration travel up", () => {
  assert.equal(forwardsChildEvent("session.tool.called"), true);
  assert.equal(forwardsChildEvent("session.tool.success"), true);
  assert.equal(forwardsChildEvent("session.text.delta"), false);
  assert.equal(forwardsChildEvent("turn_completed"), false);
});

test("the child session id is read from tool metadata", () => {
  assert.equal(childSessionOf({ sessionId: "c-1" }), "c-1");
  assert.equal(childSessionOf({ sessionID: "c-2" }), "c-2");
  assert.equal(childSessionOf({ files: [] }), undefined);
  assert.equal(childSessionOf(null), undefined);
});

function replayHarness(rootMessages, childMessages) {
  const store = new SessionStore(quiet, () => {});
  const state = store.ensure("s-1");
  const client = {
    session: {
      get: async () => ({ id: "s-1", title: "回放" }),
      list: async (params) =>
        params.parentID === "s-1"
          ? { data: [{ id: "c-1", title: "探索桌面", time: { created: 150 } }], cursor: {} }
          : { data: [], cursor: {} },
    },
    message: {
      list: async (params) => ({
        data: params.sessionID === "c-1" ? childMessages : rootMessages,
        cursor: {},
      }),
    },
  };
  return { store, state, client, blobs: new BlobStore() };
}

const subagentPart = (metadata) => ({
  type: "tool",
  id: "tool-1",
  name: "subagent",
  state: {
    status: "completed",
    input: { description: "探索桌面" },
    content: [{ type: "text", text: "结论" }],
    metadata,
    time: { start: 100, end: 300 },
  },
});

const childMessages = [
  {
    type: "assistant",
    id: "ca-1",
    content: [
      {
        type: "tool",
        id: "ct-1",
        name: "read",
        state: {
          status: "completed",
          input: { path: "README.md" },
          content: [{ type: "text", text: "正文" }],
          time: { start: 120, end: 140 },
        },
      },
    ],
    time: { created: 110, completed: 150 },
  },
];

function rootMessages(metadata) {
  return [
    { type: "user", id: "u-1", text: "看看桌面" },
    {
      type: "assistant",
      id: "a-1",
      content: [subagentPart(metadata)],
      time: { created: 100, completed: 300 },
    },
    { type: "idle", id: "i-1" },
  ];
}

for (const [label, metadata] of [
  ["metadata", { sessionId: "c-1" }],
  ["time window", {}],
]) {
  test(`replay rebuilds the subtree from ${label}`, async () => {
    const { store, state, client, blobs } = replayHarness(rootMessages(metadata), childMessages);
    await hydrateSession(store, state, client, new Set(), blobs, () => {});

    const blocks = blocksOf(state);
    const declaration = blocks.find((block) => block.kind === "subagent");
    assert.ok(declaration, "回放要补上子代理声明");
    assert.equal(declaration.id, "c-1");
    assert.equal(declaration.parent_call_id, "tool-1");

    const delegated = blocks.filter((block) => block.kind === "delegated");
    assert.equal(delegated.length, 2, "子调用与结果都要重建");
    assert.ok(delegated.every((block) => block.delegate === "c-1"));
    assert.equal(
      delegated.find((block) => block.block.kind === "tool_call").block.call_id,
      "ct-1",
    );
    assert.equal(
      delegated.find((block) => block.block.kind === "tool_result").block.output,
      "正文",
    );

    // 顺序：父调用 → 声明 → 子活动 → 父结果，和实时一致
    const kinds = blocks.map((block) =>
      block.kind === "delegated" ? `delegated:${block.block.kind}` : block.kind,
    );
    const parentResult = kinds.lastIndexOf("tool_result");
    assert.equal(kinds[0], "tool_call");
    assert.ok(kinds.indexOf("subagent") > 0);
    assert.ok(kinds.indexOf("delegated:tool_call") > kinds.indexOf("subagent"));
    assert.equal(
      parentResult,
      kinds.length - 1,
      "父卡自己的结果排在子活动之后",
    );
  });
}

test("replay keeps a running subagent's child attached", async () => {
  const messages = [
    { type: "user", id: "u-1", text: "看看桌面" },
    {
      type: "assistant",
      id: "a-1",
      content: [
        {
          type: "tool",
          id: "tool-1",
          name: "subagent",
          state: {
            status: "running",
            input: { description: "探索桌面" },
            metadata: {},
            time: { start: 100 },
          },
        },
      ],
      time: { created: 100 },
    },
  ];
  const { store, state, client, blobs } = replayHarness(messages, childMessages);
  await hydrateSession(store, state, client, new Set(["s-1"]), blobs, () => {});

  const declaration = blocksOf(state).find((block) => block.kind === "subagent");
  assert.equal(declaration?.parent_call_id, "tool-1", "在途调用也要认回子会话");
  assert.equal(state.children.get("c-1")?.callId, "tool-1", "归属要记回会话状态");

  // 附着之后才到的子活动直接挂上，不用等父调用结束
  await forwardChildEvent(store, state, blobs, "c-1", "session.tool.input.started", {
    id: "ct-2",
    name: "list",
  });
  await forwardChildEvent(store, state, blobs, "c-1", "session.tool.called", {
    id: "ct-2",
    input: {},
  });
  assert.ok(
    blocksOf(state).some(
      (block) =>
        block.kind === "delegated" &&
        block.block.kind === "tool_call" &&
        block.block.call_id === "ct-2",
    ),
    "附着后的子调用要挂进同一棵树",
  );
});
