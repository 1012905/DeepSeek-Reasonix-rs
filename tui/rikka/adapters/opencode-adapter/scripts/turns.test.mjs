import test from "node:test";
import assert from "node:assert/strict";
import { SessionStore } from "../dist/sessions/store.js";
import { keyFieldOf, toolArguments } from "../dist/sessions/tool.js";
import { interrupt } from "../dist/rpc/prompt.js";
import { streamEventHandlers } from "../dist/events/stream.js";
import { sessionEventHandlers } from "../dist/events/session.js";

test("shell cards show the command", () => {
  assert.equal(keyFieldOf("shell", { command: "ls" }), "command");
  assert.equal(keyFieldOf("bash", { command: "ls" }), "command");
  assert.equal(keyFieldOf("shell", { other: 1 }), undefined);
});

test("shell cards put the workdir before the command", () => {
  const args = JSON.parse(
    toolArguments(
      "shell",
      { command: "git pull", workdir: "C:\\work\\agent-tui\\trit", timeout: 60000 },
      "C:/work/agent-tui",
    ),
  );
  assert.equal(args.command, "cd trit && git pull");
  assert.equal(args.workdir, "C:\\work\\agent-tui\\trit");
  assert.equal(args.timeout, 60000);

  const same = JSON.parse(
    toolArguments("shell", { command: "ls", workdir: "C:\\work\\agent-tui" }, "C:/work/agent-tui"),
  );
  assert.equal(same.command, "ls");

  const no = JSON.parse(toolArguments("bash", { command: "ls" }));
  assert.equal(no.command, "ls");

  assert.equal(toolArguments("read", { path: "a" }), '{"path":"a"}');
});

test("code mode and web cards show the script and query", () => {
  assert.equal(keyFieldOf("execute", { code: "return 1" }), "code");
  assert.equal(keyFieldOf("websearch", { query: "rust 1.85" }), "query");
  assert.equal(keyFieldOf("experimental_image_generate", { prompt: "a cat" }), "prompt");
  assert.equal(
    keyFieldOf("experimental_image_generate", { prompt: "a cat", path: "assets/cat.png" }),
    "path",
  );
  assert.equal(keyFieldOf("experimental_image_generate", { images: ["a"] }), undefined);
});

function harness() {
  const sent = [];
  const store = new SessionStore(
    { sendEvent(event) { sent.push(event); }, sendGlobal() {} },
    () => {},
  );
  const state = store.ensure("s-1");
  state.activeTurn = "t-1";
  state.status = "working";
  const client = {
    session: { interrupt: async () => {} },
  };
  const runtime = {
    store,
    active: new Set(["s-1"]),
    blobs: { drop() {} },
    log() {},
    hydrateSession: async () => {},
    cancelPending: async () => {},
    client: async () => client,
    writer: { send() {} },
  };
  return { runtime, state, sent };
}

function stream(runtime, state, kind, data) {
  return streamEventHandlers[kind]({
    runtime,
    session: state.id,
    state,
    client: {},
    event: { created: data.created ?? 1000 },
    data,
  });
}

const kinds = (sent) => sent.map((entry) => entry.event.kind);

test("a late closing frame returns to its original turn", async () => {
  const { runtime, state, sent } = harness();

  stream(runtime, state, "session.reasoning.started", { assistantMessageID: "m-1", ordinal: 0 });
  stream(runtime, state, "session.reasoning.delta", {
    assistantMessageID: "m-1",
    ordinal: 0,
    delta: "先算一下",
  });
  assert.equal(sent.at(-1).event.block.kind, "thinking");
  assert.equal(sent.at(-1).event.turn, "t-1");

  await interrupt(runtime, { id: 1, params: { session: "s-1" } });
  assert.equal(state.activeTurn, undefined, "取消后立即结束当前回合");
  assert.equal(kinds(sent).filter((kind) => kind === "turn_failed").length, 1);

  const beforeClose = kinds(sent).filter((kind) => kind === "turn_started").length;
  // provider 在取消后补发同一段的收尾帧：耗时应该回填到 t-1，而不是开新回合
  stream(runtime, state, "session.reasoning.ended", {
    assistantMessageID: "m-1",
    ordinal: 0,
    text: "",
    created: 1010,
  });
  const closing = sent.at(-1).event;
  assert.equal(closing.kind, "content_delta");
  assert.equal(closing.turn, "t-1");
  assert.equal(closing.block.elapsed_ms, 10);
  assert.equal(
    kinds(sent).filter((kind) => kind === "turn_started").length,
    beforeClose,
    "收尾帧不能另起回合",
  );

  // 执行收尾时已经没有进行中的回合，不应再补一条「turn interrupted」
  sessionEventHandlers["session.execution.interrupted"]({
    runtime,
    session: state.id,
    state,
    client: {},
    event: { created: 1020 },
    data: { reason: "user" },
  });
  assert.equal(kinds(sent).filter((kind) => kind === "turn_failed").length, 1);
  assert.equal(state.status, "idle");
});

test("repeated interrupts close one turn and drop unattributed content", async () => {
  const { runtime, state, sent } = harness();

  await interrupt(runtime, { id: 1, params: { session: "s-1" } });
  await interrupt(runtime, { id: 2, params: { session: "s-1" } });
  assert.equal(kinds(sent).filter((kind) => kind === "turn_failed").length, 1);
  assert.equal(kinds(sent).filter((kind) => kind === "turn_started").length, 0, "取消不应开新回合");

  const before = sent.length;
  stream(runtime, state, "session.reasoning.delta", {
    assistantMessageID: "m-late",
    ordinal: 0,
    delta: "取消之后才到的旧片段",
  });
  assert.equal(sent.length, before, "没有归属的内容不能开新回合");
});

test("old interrupt does not close the turn started after it", async () => {
  const { runtime, state, sent } = harness();

  await interrupt(runtime, { id: 1, params: { session: "s-1" } });
  // 模拟取消后立即重发：新回合已经开始
  state.activeTurn = "t-2";
  state.status = "working";
  const before = sent.length;

  sessionEventHandlers["session.execution.interrupted"]({
    runtime,
    session: state.id,
    state,
    client: {},
    event: { created: 1020 },
    data: { reason: "user" },
  });
  assert.equal(sent.length, before, "旧执行收尾不能碰新回合");
  assert.equal(state.activeTurn, "t-2");
  assert.equal(state.status, "working");
});

test("external interrupt still closes the active turn", async () => {
  const { runtime, state, sent } = harness();

  sessionEventHandlers["session.execution.interrupted"]({
    runtime,
    session: state.id,
    state,
    client: {},
    event: { created: 1020 },
    data: { reason: "user" },
  });
  const failure = sent.find((entry) => entry.event.kind === "turn_failed");
  assert.equal(failure.event.turn, "t-1");
  assert.equal(failure.event.error.message, "turn interrupted (user)");
  assert.equal(state.status, "idle");
});

test("old execution success does not complete the new turn", async () => {
  const { runtime, state, sent } = harness();

  await interrupt(runtime, { id: 1, params: { session: "s-1" } });
  state.activeTurn = "t-2";
  state.status = "working";
  const before = sent.length;

  await sessionEventHandlers["session.execution.succeeded"]({
    runtime,
    session: state.id,
    state,
    client: {},
    event: { created: 1030 },
    data: {},
  });
  assert.equal(sent.length, before, "旧执行的成功不能收掉新回合");
  assert.equal(state.activeTurn, "t-2");
  assert.equal(state.status, "working");
});

test("live write emits file content without a diff", async () => {
  const { runtime, state, sent } = harness();
  const source = "print('hi')\n";

  stream(runtime, state, "session.tool.input.started", {
    assistantMessageID: "m-1",
    id: "tool-1",
    name: "write",
  });
  stream(runtime, state, "session.tool.called", {
    assistantMessageID: "m-1",
    id: "tool-1",
    input: { path: "src/hello.py", content: source },
  });
  await stream(runtime, state, "session.tool.success", {
    assistantMessageID: "m-1",
    id: "tool-1",
    content: [{ type: "text", text: "Wrote file" }],
    metadata: { truncated: false },
  });

  const blocks = sent
    .filter((entry) => entry.event.kind === "content_delta")
    .map((entry) => entry.event.block);
  const content = blocks.find((block) => block.kind === "file_content");
  assert.ok(content, "live write must emit file content");
  const call = blocks.find((block) => block.kind === "tool_call");
  assert.equal(call?.key_field, "path", "write cards show the path");
  assert.equal(content.call_id, "tool-1");
  assert.equal(content.path, "src/hello.py");
  assert.equal(content.text, source);
  assert.equal(
    blocks.some((block) => block.kind === "diff"),
    false,
    "write has no old content, so it must not fake a diff",
  );
});

test("live read emits file content and suppresses the numbered result", async () => {
  const { runtime, state, sent } = harness();
  const output = ["Read file src/main.rs, lines 7-8", "7: fn main() {", "8: }"].join(
    "\n",
  );

  stream(runtime, state, "session.tool.input.started", {
    assistantMessageID: "m-1",
    id: "tool-1",
    name: "read",
  });
  stream(runtime, state, "session.tool.called", {
    assistantMessageID: "m-1",
    id: "tool-1",
    input: { path: "src/main.rs" },
  });
  await stream(runtime, state, "session.tool.success", {
    assistantMessageID: "m-1",
    id: "tool-1",
    content: [{ type: "text", text: output }],
    metadata: { truncated: false },
  });

  const blocks = sent
    .filter((entry) => entry.event.kind === "content_delta")
    .map((entry) => entry.event.block);
  const content = blocks.find((block) => block.kind === "file_content");
  assert.ok(content, "live read must emit file content");
  assert.equal(content.path, "src/main.rs");
  assert.equal(content.text, "fn main() {\n}");
  assert.equal(content.start_line, 7, "line numbers follow the read offset");
  assert.equal(content.truncated, undefined);
  const result = blocks.find((block) => block.kind === "tool_result");
  assert.equal(result.output, "", "raw line-numbered result is not repeated");
  assert.equal(result.is_error, false);
});

const notices = (sent) =>
  sent.filter((entry) => entry.event.kind === "notice").map((entry) => entry.event);

test("a retry stays working and notices once per attempt", () => {
  const { runtime, state, sent } = harness();

  sessionEventHandlers["session.retry.scheduled"]({
    runtime,
    session: state.id,
    state,
    client: {},
    event: { id: "e-retry", created: 1040 },
    data: {
      assistantMessageID: "m-2",
      attempt: 2,
      error: { message: "429 Too Many Requests" },
    },
  });

  assert.equal(state.status, "working", "重试不是等待用户应答");
  assert.equal(state.activeTurn, "t-1", "重试不能收掉当前回合");
  assert.equal(sent.filter((entry) => entry.event.kind === "turn_failed").length, 0);
  const first = notices(sent);
  assert.equal(first.length, 1);
  assert.equal(first[0].code, "opencode.retry");
  assert.equal(first[0].params.attempt, "2");
  assert.equal(first[0].params.message, "429 Too Many Requests");

  // 同一次重试的 status 事件不再重复通知
  sessionEventHandlers["session.status"]({
    runtime,
    session: state.id,
    state,
    client: {},
    event: { id: "e-status", created: 1041 },
    data: { status: { type: "retry", attempt: 2, message: "429 Too Many Requests" } },
  });
  assert.equal(notices(sent).length, 1);

  // 下一次重试是新的一条
  sessionEventHandlers["session.status"]({
    runtime,
    session: state.id,
    state,
    client: {},
    event: { id: "e-status-2", created: 1042 },
    data: { status: { type: "retry", attempt: 3, message: "503 Service Unavailable" } },
  });
  assert.equal(notices(sent).length, 2);
});

test("a retry pulls a waiting session back to working", () => {
  const { runtime, state, sent } = harness();
  state.status = "waiting";

  sessionEventHandlers["session.status"]({
    runtime,
    session: state.id,
    state,
    client: {},
    event: { id: "e-retry", created: 1050 },
    data: { status: { type: "retry", attempt: 1, message: "timeout" } },
  });

  assert.equal(state.status, "working");
  assert.ok(
    sent.some(
      (entry) =>
        entry.event.kind === "session_updated" && entry.event.meta.status === "working",
    ),
  );
});

