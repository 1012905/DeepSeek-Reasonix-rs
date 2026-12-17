import test from "node:test";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { BlobStore } from "../dist/blobs.js";
import { hydrateSession } from "../dist/sessions/loader.js";
import { SessionStore } from "../dist/sessions/store.js";
import { emitSystemPrompt } from "../dist/sessions/system.js";

const dataUri = (bytes, mime = "image/png") =>
  `data:${mime};base64,${Buffer.from(bytes).toString("base64")}`;

function harness(messages) {
  const store = new SessionStore({ sendEvent() {}, sendGlobal() {} }, () => {});
  const state = store.ensure("s-1");
  const client = {
    session: { get: async () => ({ id: "s-1", title: "回放" }) },
    message: { list: async () => ({ data: messages, cursor: {} }) },
  };
  const blobs = new BlobStore();
  return { store, state, client, blobs };
}

const blocksOf = (state) =>
  state.replay
    .map((entry) => entry.event)
    .filter((event) => event.kind === "content_delta")
    .map((event) => event.block);

const turn = (content) => ({
  type: "assistant",
  id: "a-1",
  content,
  time: { created: 1, completed: 2 },
});

const completedTool = (content) => ({
  type: "tool",
  id: "tool-1",
  name: "generate_image",
  state: { status: "completed", input: { prompt: "x" }, content },
});

test("replay rebuilds image blocks and keeps their blobs readable", async () => {
  const bytes = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
  const { store, state, client, blobs } = harness([
    { type: "user", id: "u-1", text: "画一张图" },
    turn([
      { type: "text", text: "好的" },
      completedTool([
        { type: "text", text: "已生成" },
        { type: "file", uri: dataUri(bytes), mime: "image/png", name: "shot.png" },
      ]),
    ]),
    { type: "idle", id: "i-1" },
  ]);

  await hydrateSession(store, state, client, new Set(), blobs, () => {});

  const blocks = blocksOf(state);
  const result = blocks.find((block) => block.kind === "tool_result");
  assert.equal(result.output, "已生成", "tool result keeps the text output");
  assert.equal(
    blocks.some((block) => block.kind === "diff"),
    false,
    "a tool without file metadata emits no diff",
  );

  const image = blocks.find((block) => block.kind === "image");
  assert.ok(image, "replay must rebuild the image block");
  assert.equal(image.blob.size, bytes.length);
  assert.equal(image.blob.mime, "image/png");
  assert.equal(image.blob.name, "shot.png");
  assert.equal(image.call_id, "tool-1", "the image points back at its tool call");

  const chunk = await blobs.chunk(image.blob.id, 0, 64);
  assert.deepEqual([...chunk.bytes], [...bytes], "replayed blob stays readable");
});

test("replay rebuilds the attachments carried by a user message", async () => {
  const bytes = Buffer.from([0x89, 0x50, 0x4e, 0x47, 1, 2, 3]);
  const { store, state, client, blobs } = harness([
    {
      type: "user",
      id: "u-1",
      text: "看图",
      files: [
        { data: bytes.toString("base64"), mime: "image/png", source: { type: "inline" }, name: "shot.png" },
      ],
    },
    { type: "idle", id: "i-1" },
  ]);

  await hydrateSession(store, state, client, new Set(), blobs, () => {});

  const user = state.replay.map((entry) => entry.event).find((event) => event.kind === "user_message");
  assert.equal(user.text, "看图");
  assert.equal(user.attachments.length, 1, "历史里同一条用户消息带回附件");
  const [ref] = user.attachments;
  assert.equal(ref.mime, "image/png");
  assert.equal(ref.name, "shot.png");
  assert.equal(ref.size, bytes.length);
  const chunk = await blobs.chunk(ref.id, 0, 64);
  assert.deepEqual([...chunk.bytes], [...bytes], "重建的引用能取回原字节");
});

test("replay rebuilds the skills carried by a user message", async () => {
  const { store, state, client, blobs } = harness([
    {
      type: "user",
      id: "u-1",
      text: "看看这次改动",
      skills: [{ id: "sk-1", name: "review" }],
    },
    { type: "idle", id: "i-1" },
  ]);

  await hydrateSession(store, state, client, new Set(), blobs, () => {});

  const user = state.replay.map((entry) => entry.event).find((event) => event.kind === "user_message");
  assert.equal(user.text, "看看这次改动");
  assert.deepEqual(user.skills, ["review"], "历史里同一条用户消息带回技能名");
});

test("replay falls back to the skill id when the name is missing", async () => {
  const { store, state, client, blobs } = harness([
    { type: "user", id: "u-1", text: "", skills: [{ id: "sk-1" }] },
    { type: "idle", id: "i-1" },
  ]);

  await hydrateSession(store, state, client, new Set(), blobs, () => {});

  const user = state.replay.map((entry) => entry.event).find((event) => event.kind === "user_message");
  assert.equal(user.text, "");
  assert.deepEqual(user.skills, ["sk-1"]);
});

test("replay rebuilds file diffs from tool metadata", async () => {
  const { store, state, client, blobs } = harness([
    { type: "user", id: "u-1", text: "改一下" },
    turn([
      { type: "text", text: "改好了" },
      {
        type: "tool",
        id: "tool-1",
        name: "edit",
        state: {
          status: "completed",
          input: { filePath: "src/main.rs" },
          content: [{ type: "text", text: "Edit applied" }],
          metadata: {
            files: [
              {
                file: "src/main.rs",
                patch: "@@ -1 +1 @@\n-old\n+new\n",
                additions: 1,
                deletions: 1,
                status: "modified",
              },
              {
                file: "src/new.rs",
                patch: "@@ -0,0 +1 @@\n+new\n",
                additions: 1,
                deletions: 0,
                status: "added",
              },
            ],
          },
          time: { start: 2_000, end: 4_000 },
        },
      },
    ]),
    { type: "idle", id: "i-1" },
  ]);

  await hydrateSession(store, state, client, new Set(), blobs, () => {});

  const diffs = blocksOf(state).filter((block) => block.kind === "diff");
  assert.equal(diffs.length, 2, "one block per changed file");
  const call = blocksOf(state).find((block) => block.kind === "tool_call");
  assert.equal(call?.key_field, "filePath", "edit cards show the file path");
  assert.equal(diffs[0].call_id, "tool-1");
  assert.equal(diffs[0].path, "src/main.rs");
  assert.equal(diffs[0].status, "modified");
  assert.equal(diffs[0].additions, 1);
  assert.equal(diffs[0].deletions, 1);
  assert.equal(diffs[1].path, "src/new.rs");
  assert.equal(diffs[1].status, "added");
  assert.equal(diffs[1].additions, 1);
  assert.equal(diffs[1].deletions, 0);
  assert.equal(
    state.replay.find(
      (entry) => entry.event.kind === "content_delta" && entry.event.block?.kind === "diff",
    )?.at_ms,
    4_000,
    "diff uses the tool end time",
  );
});

test("replay rebuilds written file content from write input", async () => {
  const source = "print('hi')\n";
  const { store, state, client, blobs } = harness([
    { type: "user", id: "u-1", text: "写文件" },
    turn([
      {
        type: "tool",
        id: "tool-1",
        name: "write",
        state: {
          status: "completed",
          input: { path: "src/hello.py", content: source },
          content: [{ type: "text", text: "Wrote file" }],
          time: { start: 2_000, end: 4_000 },
        },
      },
    ]),
    { type: "idle", id: "i-1" },
  ]);

  await hydrateSession(store, state, client, new Set(), blobs, () => {});

  const content = blocksOf(state).find((block) => block.kind === "file_content");
  assert.ok(content, "replay must rebuild the written file content");
  assert.equal(content.call_id, "tool-1");
  assert.equal(content.path, "src/hello.py");
  assert.equal(content.text, source);
  assert.equal(
    blocksOf(state).some((block) => block.kind === "diff"),
    false,
    "write has no old content, so it must not fake a diff",
  );
});

test("replay rebuilds read content without the heading or line prefixes", async () => {
  const output = ["Read file src/main.rs, lines 1-2", "1: fn main() {", "2: }"].join(
    "\n",
  );
  const { store, state, client, blobs } = harness([
    { type: "user", id: "u-1", text: "读一下" },
    turn([
      {
        type: "tool",
        id: "tool-1",
        name: "read",
        state: {
          status: "completed",
          input: { path: "src/main.rs" },
          content: [{ type: "text", text: output }],
          time: { start: 2_000, end: 4_000 },
        },
      },
    ]),
    { type: "idle", id: "i-1" },
  ]);

  await hydrateSession(store, state, client, new Set(), blobs, () => {});

  const blocks = blocksOf(state);
  const content = blocks.find((block) => block.kind === "file_content");
  assert.ok(content, "replay must rebuild read content");
  assert.equal(content.call_id, "tool-1");
  assert.equal(content.path, "src/main.rs");
  assert.equal(content.text, "fn main() {\n}");
  assert.equal(content.start_line, undefined, "a full read starts at line 1");
  const result = blocks.find((block) => block.kind === "tool_result");
  assert.equal(result.output, "", "raw line-numbered output is not repeated");
  assert.equal(result.is_error, false);
});

test("replay keeps a paged read's starting line and truncation", async () => {
  const output = [
    "Read file src/big.rs, lines 100-101",
    "100: first",
    "101: second",
    "[Output truncated. Continue reading with offset: 102]",
  ].join("\n");
  const { store, state, client, blobs } = harness([
    { type: "user", id: "u-1", text: "读大文件" },
    turn([
      {
        type: "tool",
        id: "tool-1",
        name: "read",
        state: {
          status: "completed",
          input: { path: "src/big.rs" },
          content: [{ type: "text", text: output }],
        },
      },
    ]),
    { type: "idle", id: "i-1" },
  ]);

  await hydrateSession(store, state, client, new Set(), blobs, () => {});

  const content = blocksOf(state).find((block) => block.kind === "file_content");
  assert.ok(content);
  assert.equal(content.text, "first\nsecond");
  assert.equal(content.start_line, 100);
  assert.equal(content.truncated, true);
});

test("replay leaves a directory read's listing as a tool result", async () => {
  const output = ["Read directory src, entries 1-2", "main.rs", "lib.rs"].join("\n");
  const { store, state, client, blobs } = harness([
    { type: "user", id: "u-1", text: "看目录" },
    turn([
      {
        type: "tool",
        id: "tool-1",
        name: "read",
        state: {
          status: "completed",
          input: { path: "src" },
          content: [{ type: "text", text: output }],
        },
      },
    ]),
    { type: "idle", id: "i-1" },
  ]);

  await hydrateSession(store, state, client, new Set(), blobs, () => {});

  const blocks = blocksOf(state);
  assert.equal(
    blocks.some((block) => block.kind === "file_content"),
    false,
    "directory entries are not file content",
  );
  const result = blocks.find((block) => block.kind === "tool_result");
  assert.equal(result.output, output, "directory listing stays visible");
});

test("replay keeps a PDF read on the image/file path", async () => {
  const { store, state, client, blobs } = harness([
    { type: "user", id: "u-1", text: "读 PDF" },
    turn([
      {
        type: "tool",
        id: "tool-1",
        name: "read",
        state: {
          status: "completed",
          input: { path: "docs/spec.pdf" },
          content: [
            { type: "text", text: "PDF read successfully" },
            { type: "file", uri: "file:///tmp/spec.pdf", mime: "application/pdf" },
          ],
        },
      },
    ]),
    { type: "idle", id: "i-1" },
  ]);

  await hydrateSession(store, state, client, new Set(), blobs, () => {});

  const blocks = blocksOf(state);
  assert.equal(
    blocks.some((block) => block.kind === "file_content"),
    false,
    "PDF is not text content",
  );
  assert.ok(
    blocks.some((block) => block.kind === "file_ref"),
    "PDF keeps its file reference",
  );
  const result = blocks.find((block) => block.kind === "tool_result");
  assert.equal(result.output, "PDF read successfully");
});

test("replay turns non-image file content into file references", async () => {
  const { store, state, client, blobs } = harness([
    { type: "user", id: "u-1", text: "读附件" },
    turn([
      completedTool([
        { type: "text", text: "已读取" },
        { type: "file", uri: "file:///tmp/notes.pdf", mime: "application/pdf" },
      ]),
    ]),
    { type: "idle", id: "i-1" },
  ]);

  await hydrateSession(store, state, client, new Set(), blobs, () => {});

  const ref = blocksOf(state).find((block) => block.kind === "file_ref");
  assert.ok(ref, "replay must rebuild the file reference");
  assert.equal(ref.path, "tmp/notes.pdf");
});

test("replay keeps a streaming tool call without inventing a result", async () => {
  const { store, state, client, blobs } = harness([
    { type: "user", id: "u-1", text: "跑一下" },
    turn([
      {
        type: "tool",
        id: "tool-1",
        name: "bash",
        state: { status: "streaming", input: '{"command":"ls' },
      },
    ]),
  ]);

  await hydrateSession(store, state, client, new Set(), blobs, () => {});

  const blocks = blocksOf(state);
  const call = blocks.find((block) => block.kind === "tool_call");
  assert.equal(call.arguments, '{"command":"ls', "partial input stays raw");
  assert.equal(
    blocks.some((block) => block.kind === "tool_result"),
    false,
    "an unfinished tool has no result block",
  );
});

test("replay reports a failed tool with its error text", async () => {
  const { store, state, client, blobs } = harness([
    { type: "user", id: "u-1", text: "跑一下" },
    turn([
      {
        type: "tool",
        id: "tool-1",
        name: "bash",
        state: { status: "error", input: {}, error: { type: "tool", message: "boom" } },
      },
    ]),
    { type: "idle", id: "i-1" },
  ]);

  await hydrateSession(store, state, client, new Set(), blobs, () => {});

  const result = blocksOf(state).find((block) => block.kind === "tool_result");
  assert.equal(result.is_error, true);
  assert.equal(result.output, "boom");
});

test("replay stamps every event with the provider clock", async () => {
  const { store, state, client, blobs } = harness([
    { type: "user", id: "u-1", text: "带时刻的一轮", time: { created: 1_000 } },
    {
      type: "assistant",
      id: "a-1",
      content: [
        { type: "text", text: "好的" },
        {
          type: "tool",
          id: "tool-1",
          name: "read",
          state: {
            status: "completed",
            input: { path: "a.rs" },
            content: [{ type: "text", text: "内容" }],
            time: { start: 2_000, end: 4_000 },
          },
        },
      ],
      time: { created: 1_500, completed: 5_000 },
    },
    { type: "idle", id: "i-1" },
  ]);

  await hydrateSession(store, state, client, new Set(), blobs, () => {});

  const stamp = (predicate) => state.replay.find(predicate)?.at_ms;
  assert.equal(stamp((entry) => entry.event.kind === "turn_started"), 1_000);
  assert.equal(stamp((entry) => entry.event.kind === "user_message"), 1_000);
  assert.equal(
    stamp((entry) => entry.event.kind === "content_delta" && entry.event.block.kind === "tool_call"),
    2_000,
  );
  assert.equal(
    stamp((entry) => entry.event.kind === "content_delta" && entry.event.block.kind === "tool_result"),
    4_000,
  );
  assert.equal(stamp((entry) => entry.event.kind === "turn_completed"), 5_000);
});

test("replay leaves the clock out when the provider gives none", async () => {
  const { store, state, client, blobs } = harness([
    { type: "user", id: "u-1", text: "没时刻的一轮" },
    {
      type: "assistant",
      id: "a-1",
      content: [
        { type: "text", text: "好的" },
        {
          type: "tool",
          id: "tool-1",
          name: "read",
          // 工具自己没带 time.start/time.end
          state: { status: "completed", input: { path: "a.rs" }, content: [] },
        },
      ],
      time: { created: 1_500 },
    },
    { type: "idle", id: "i-1" },
  ]);

  await hydrateSession(store, state, client, new Set(), blobs, () => {});

  const stamp = (predicate) => state.replay.find(predicate)?.at_ms;
  assert.equal(
    stamp((entry) => entry.event.block?.kind === "tool_call"),
    1_500,
    "工具开始缺失时退回所属消息的时刻",
  );
  assert.equal(
    stamp((entry) => entry.event.block?.kind === "tool_result"),
    undefined,
    "结束时刻给不出就省略，不编造当下",
  );
});

test("replay reports the agent system prompt and its own clock", async () => {
  const store = new SessionStore({ sendEvent() {}, sendGlobal() {} }, () => {});
  const state = store.ensure("s-1");
  let asked;
  const client = {
    session: {
      get: async () => ({
        id: "s-1",
        title: "回放",
        agent: "build",
        location: { directory: "/work/project" },
      }),
    },
    agent: {
      get: async (input) => {
        asked = input;
        return {
          data: { id: input.agentID, system: "You are the mock agent.\nKeep diffs small.\n" },
        };
      },
    },
    message: { list: async () => ({ data: [], cursor: {} }) },
  };
  await hydrateSession(store, state, client, new Set(), new BlobStore(), () => {});

  const prompt = state.replay.find((entry) => entry.event.kind === "system_prompt");
  assert.ok(prompt, "hydrate must report the system prompt");
  assert.equal(prompt.event.session, "s-1");
  assert.match(prompt.event.text, /Keep diffs small/);
  assert.equal(prompt.event.text.endsWith("\n"), false, "两端空白要去掉");
  assert.deepEqual(asked.location, { directory: "/work/project" }, "要按会话目录取 agent");
});

test("an agent without a system prompt clears the previous one", async () => {
  const store = new SessionStore({ sendEvent() {}, sendGlobal() {} }, () => {});
  const state = store.ensure("s-1");
  state.agent = "build";
  state.systemText = "old prompt";
  const client = { agent: { get: async () => ({ data: { id: "build" } }) } };

  await emitSystemPrompt(store, state, client, () => {}, false);

  const prompt = state.replay.find((entry) => entry.event.kind === "system_prompt");
  assert.ok(prompt, "没有 system 也要发一条清空事件");
  assert.equal(prompt.event.text, "");
  assert.equal(state.systemText, undefined, "清空后不再记住旧文本");
});

test("replay folds system and synthetic messages into context blocks", async () => {
  const { store, state, client, blobs } = harness([
    { type: "user", id: "u-1", text: "开始" },
    {
      type: "system",
      id: "sys-1",
      text: "<system-reminder>先读投影</system-reminder>",
      description: "system_reminder",
      time: { created: 3 },
    },
    { type: "synthetic", id: "syn-1", text: "工作区已切换", time: { created: 4 } },
    turn([{ type: "text", text: "好" }]),
    { type: "idle", id: "i-1" },
  ]);

  await hydrateSession(store, state, client, new Set(), blobs, () => {});

  const contexts = blocksOf(state).filter((block) => block.kind === "context");
  assert.equal(contexts.length, 2);
  assert.equal(contexts[0].source, "system_reminder");
  assert.match(contexts[0].text, /先读投影/);
  assert.equal(contexts[1].source, "synthetic", "没有描述就按消息类型归类");
});

test("replay turns a goal synthetic message into an injected context row", async () => {
  const { store, state, client, blobs } = harness([
    { type: "user", id: "u-1", text: "开工" },
    { ...turn([{ type: "text", text: "先这轮" }]), id: "a-1" },
    { type: "idle", id: "i-1" },
    {
      type: "synthetic",
      id: "g-1",
      text: "继续推进目标：收掉契约",
      metadata: { source: "goal" },
      time: { created: 5 },
    },
    { ...turn([{ type: "text", text: "续跑" }]), id: "a-2", time: { created: 6, completed: 7 } },
    { type: "idle", id: "i-2" },
  ]);

  await hydrateSession(store, state, client, new Set(), blobs, () => {});

  const started = state.replay.filter((entry) => entry.event.kind === "turn_started");
  assert.equal(started.at(-1).event.turn, "g-1", "注入要另起回合，不能并进上一回合");
  const injected = blocksOf(state).filter(
    (block) => block.kind === "context" && block.source === "goal",
  );
  assert.equal(injected.length, 1);
  assert.match(injected[0].text, /继续推进目标/);
  assert.equal(
    state.replay.some(
      (entry) => entry.event.kind === "user_message" && entry.event.turn === "g-1",
    ),
    false,
    "goal 回合不能冒充用户消息",
  );
});

test("a synthetic message before the first turn falls back to a notice", async () => {
  const { store, state, client, blobs } = harness([
    { type: "synthetic", id: "syn-0", text: "开场注入", time: { created: 1 } },
    { type: "user", id: "u-1", text: "开始" },
    turn([{ type: "text", text: "好" }]),
    { type: "idle", id: "i-1" },
  ]);

  await hydrateSession(store, state, client, new Set(), blobs, () => {});

  assert.equal(
    blocksOf(state).filter((block) => block.kind === "context").length,
    0,
    "Context 必须挂在某一轮里",
  );
  const notice = state.replay.find((entry) => entry.event.kind === "notice");
  assert.ok(notice, "没有回合的 synthetic 要和实时一样退回通知");
  assert.equal(notice.event.code, "opencode.synthetic");
  assert.equal(notice.event.params.text, "开场注入");
});

test("a system message before the first turn stays out of the transcript", async () => {
  const { store, state, client, blobs } = harness([
    { type: "system", id: "sys-0", text: "开场提示", time: { created: 1 } },
    { type: "user", id: "u-1", text: "开始" },
    turn([{ type: "text", text: "好" }]),
    { type: "idle", id: "i-1" },
  ]);

  await hydrateSession(store, state, client, new Set(), blobs, () => {});

  assert.equal(
    state.replay.some((entry) => entry.event.kind === "notice"),
    false,
    "system 消息没有实时事件，不该凭空补一条通知",
  );
  assert.equal(blocksOf(state).filter((block) => block.kind === "context").length, 0);
});
