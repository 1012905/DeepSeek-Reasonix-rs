import { spawn } from "node:child_process";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";
import { OpenCode } from "@opencode/client";
import { Service } from "@opencode/client/service";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const child = spawn(process.execPath, [join(root, "dist/main.js")], {
  cwd: root,
  stdio: ["pipe", "pipe", "pipe"],
});

const lines = createInterface({ input: child.stdout, crlfDelay: Infinity });
const stderr = createInterface({ input: child.stderr, crlfDelay: Infinity });
const inbox = [];
const waiters = [];
const eventLog = [];

stderr.on("line", (line) => process.stderr.write(`[adapter] ${line}\n`));
lines.on("line", (line) => {
  let message;
  try {
    message = JSON.parse(line);
  } catch {
    throw new Error(`bad protocol line: ${line}`);
  }
  if (message.method === "event") {
    eventLog.push(message.params.event);
    return;
  }
  const waiter = waiters.shift();
  if (waiter) waiter.resolve(message);
  else inbox.push(message);
});

let nextId = 1;
function send(method, params = {}) {
  const id = `smoke-${nextId++}`;
  child.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", id, method, params })}\n`);
  return id;
}

function nextMessage(timeoutMs = 15_000) {
  if (inbox.length > 0) return Promise.resolve(inbox.shift());
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error("timed out waiting for adapter message")), timeoutMs);
    waiters.push({
      resolve: (message) => {
        clearTimeout(timer);
        resolve(message);
      },
    });
  });
}

async function call(method, params = {}) {
  const id = send(method, params);
  for (;;) {
    const message = await nextMessage();
    if (message.id === id) {
      if (message.error) throw new Error(`${method}: ${message.error.message}`);
      return message.result;
    }
  }
}

function sessionOfEvent(event) {
  return event.session ?? event.meta?.id ?? event.error?.session;
}

async function waitForEvent(predicate, timeoutMs = 90_000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    const index = eventLog.findIndex(predicate);
    if (index >= 0) return eventLog.splice(index, 1)[0];
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
  console.error("eventLog", eventLog.map((event) => `${event.kind}:${sessionOfEvent(event) ?? "-"}`).slice(-12));
  throw new Error("timed out waiting for adapter event");
}

const started = Date.now();
try {
  const init = await call("initialize", {
    protocol: { major: 2, minor: 0 },
    client: { name: "smoke", version: "0.1.0" },
    limits: { max_inflight_events_per_session: 64, max_blob_bytes: 1024 * 1024 },
  });
  console.log("initialize", init.adapter.id, init.capabilities.length);
  if (init.protocol?.major !== 2) throw new Error("adapter must speak protocol 2.x");
  const advertised = new Set(init.capabilities);
  for (const id of [
    "chat.stream",
    "prompt.send",
    "prompt.attachments",
    "prompt.delivery",
    "sessions.interrupt_keep_queue",
    "sessions.park",
    "sessions.switch_running",
    "sessions.replay",
    "sessions.fork",
    "sessions.rewind",
    "models.list",
    "models.switch",
    "models.effort",
    "agents.list",
    "agents.switch",
    "commands.invoke",
    "commands.list",
    "status.fields",
    "goal.state",
    "goal.control",
  ]) {
    if (!advertised.has(id)) throw new Error(`missing capability ${id}`);
  }
  // 硬依赖闭合：子能力必须带上前置；planned 永不声明
  for (const [child, parent] of Object.entries({
    "prompt.attachments": "prompt.send",
    "prompt.delivery": "prompt.send",
    "sessions.interrupt_keep_queue": "sessions.interrupt",
    "sessions.switch_running": "sessions.park",
    "sessions.fork": "sessions.park",
    "sessions.rewind": "sessions.replay",
    "models.switch": "models.list",
    "models.effort": "models.list",
    "agents.switch": "agents.list",
    "commands.list": "commands.invoke",
    "status.cost": "status.fields",
  })) {
    if (advertised.has(child) && !advertised.has(parent)) {
      throw new Error(`${child} advertised without hard prerequisite ${parent}`);
    }
  }
  for (const planned of ["sessions.export", "files.shared"]) {
    if (advertised.has(planned)) throw new Error(`planned capability ${planned} must not be advertised`);
  }
  if (!init.capabilities.includes("models.list") || !init.capabilities.includes("models.switch")) {
    throw new Error("adapter must advertise models.list and models.switch");
  }

  const catalog = await call("models.list");
  const preferred = catalog.models.find((model) => model.is_default);
  console.log("models.list", catalog.models.length, "default", preferred?.id ?? "-");
  if (catalog.models.length === 0) throw new Error("expected at least one model");
  if (!preferred) throw new Error("expected a default model");

  const list = await call("session.list");
  console.log("session.list", list.sessions.length);
  if (list.sessions.length === 0) throw new Error("expected at least one session");

  const target = list.sessions[0];
  const first = await call("session.attach", { session: target.id, limit: 20 });
  console.log("attach", target.id, first.events.length, first.next_cursor ?? "done");
  if (first.events.length === 0) throw new Error("expected replay events");
  const replay = [...first.events];
  let cursor = first.next_cursor;
  for (let page = 0; cursor && page < 10; page += 1) {
    const next = await call("session.attach", { session: target.id, cursor, limit: 20 });
    replay.push(...next.events);
    cursor = next.next_cursor;
  }
  const seqs = replay.map((event) => event.seq);
  for (let index = 1; index < seqs.length; index += 1) {
    if (seqs[index] !== seqs[index - 1] + 1) throw new Error("replay seq is not contiguous");
  }
  console.log("replay", replay.length, "events");

  const commands = await call("commands.list", { session: target.id });
  console.log("commands.list", commands.commands.length);

  const files = await call("files.complete", { session: target.id, query: "src", limit: 5 });
  console.log("files.complete", files.items.length);

  const created = await call("session.create", {
    cwd: root,
    title: "adapter-smoke",
  });
  console.log("session.create", created.session.id, created.session.status, created.session.model);
  if (created.session.model !== preferred.id) {
    throw new Error(`new session should default to ${preferred.id}, got ${created.session.model}`);
  }

  const alternate = catalog.models.find((model) => model.id !== created.session.model);
  if (alternate) {
    const result = await call("model.set", {
      session: created.session.id,
      model: alternate.id,
    });
    if (result !== null) throw new Error("model.set must return null");
    const switched = await waitForEvent(
      (event) =>
        event.kind === "session_updated" &&
        event.meta?.id === created.session.id &&
        event.meta.model === alternate.id,
    );
    console.log("model.set", switched.meta.model);
  } else {
    console.log("model.set skipped (single model)");
  }

  if (alternate) {
    const explicit = await call("session.create", {
      cwd: root,
      title: "adapter-smoke-model",
      model: alternate.id,
    });
    console.log("session.create model", explicit.session.model);
    if (explicit.session.model !== alternate.id) {
      throw new Error(`create-time model should be ${alternate.id}, got ${explicit.session.model}`);
    }
    await call("session.delete", { session: explicit.session.id });
  }

  const endpoint = (await Service.discover()) ?? (await Service.ensure());
  const direct = OpenCode.make({ baseUrl: endpoint.url, headers: Service.headers(endpoint) });
  await direct.session.update({ sessionID: created.session.id, title: "adapter-smoke-live" });
  const live = await waitForEvent(
    (event) =>
      event.kind === "session_updated" &&
      sessionOfEvent(event) === created.session.id &&
      event.meta.title === "adapter-smoke-live",
    20_000,
  );
  console.log("live-update", live.meta.title);

  const empty = await call("session.attach", { session: created.session.id, limit: 20 });
  console.log("attach-new", empty.events.length, empty.session.model);
  if (alternate && empty.session.model !== alternate.id) {
    throw new Error(`attach snapshot should report ${alternate.id}`);
  }

  await call("session.rename", { session: created.session.id, title: "adapter-smoke-renamed" });
  const renamed = await call("session.attach", { session: created.session.id, limit: 100 });
  const meta = renamed.events
    .filter((event) => event.event.kind === "session_updated")
    .at(-1)?.event.meta;
  console.log("rename", meta?.title);
  if (meta?.title !== "adapter-smoke-renamed") throw new Error("rename did not reach replay");

  if (process.env.SMOKE_PROMPT === "1") {
    const result = await call("prompt", {
      session: created.session.id,
      text: "只回复 ok，不要使用任何工具。",
      delivery: "steer",
    });
    console.log("prompt", result.turn);
    const completion = await waitForEvent(
      (event) =>
        (event.kind === "turn_completed" || event.kind === "turn_failed") &&
        event.session === created.session.id &&
        event.turn === result.turn,
    );
    if (completion.kind === "turn_failed") {
      const message = completion.error?.message ?? "";
      if (completion.error?.code === "rate_limit" || /usage limit|quota|limit reached/i.test(message)) {
        console.log("prompt-error-path", completion.error.code, JSON.stringify(message));
      } else {
        throw new Error(`prompt failed: ${message}`);
      }
    } else {
      const deltas = eventLog.filter(
        (event) => event.kind === "content_delta" && event.session === created.session.id,
      );
      const text = deltas
        .filter((event) => event.block?.kind === "text")
        .map((event) => event.block.text)
        .join("");
      console.log("turn-completed", completion.usage ?? {}, "text", JSON.stringify(text));
    }

    if (process.env.SMOKE_REWIND === "1" && completion.kind === "turn_completed") {
      const turn = result.turn;
      const rewound = await call("session.rewind", { session: created.session.id, at: turn });
      if (rewound !== null) throw new Error("session.rewind must return null");
      await waitForEvent(
        (event) =>
          event.kind === "session_rewound" &&
          event.session === created.session.id &&
          event.at === turn,
        20_000,
      );
      await waitForEvent(
        (event) =>
          event.kind === "notice" &&
          event.session === created.session.id &&
          event.code === "stream_rebuilt",
        20_000,
      );

      const replay = [];
      let rewindCursor;
      for (let page = 0; page < 10; page += 1) {
        const next = await call("session.attach", {
          session: created.session.id,
          ...(rewindCursor === undefined ? {} : { cursor: rewindCursor }),
          limit: 100,
        });
        replay.push(...next.events);
        rewindCursor = next.next_cursor;
        if (!rewindCursor) break;
      }
      const seqs = replay.map((event) => event.seq);
      for (let index = 1; index < seqs.length; index += 1) {
        if (seqs[index] !== seqs[index - 1] + 1) throw new Error("rewound replay is not contiguous");
      }
      const hasTurn = replay.some((entry) =>
        ["turn_started", "user_message", "turn_completed", "turn_failed", "content_delta"].includes(
          entry.event.kind,
        ) && entry.event.turn === turn,
      );
      if (hasTurn) throw new Error("rewound replay still contains the deleted turn");

      const endpoint = (await Service.discover()) ?? (await Service.ensure());
      const direct = OpenCode.make({ baseUrl: endpoint.url, headers: Service.headers(endpoint) });
      const messages = await direct.session.context({ sessionID: created.session.id });
      if (messages.some((message) => message.id === turn)) {
        throw new Error("opencode still stores the reverted user message");
      }
      console.log("rewind", turn, "replay", replay.length);
    }
  }

  // 目标：设 / 暂停 / 恢复 / 清除各一次。状态只认 `goal` 事件，应答不说明生效
  const goalEvent = (predicate) =>
    waitForEvent(
      (event) => event.kind === "goal" && event.session === created.session.id && predicate(event.goal),
      20_000,
    );
  await call("goal.set", { session: created.session.id, objective: "adapter smoke goal" });
  const goalActive = await goalEvent((goal) => goal?.phase === "active");
  console.log("goal.set", goalActive.goal.progress?.kind, goalActive.goal.progress?.started ?? "-");
  if (goalActive.goal.objective !== "adapter smoke goal") {
    throw new Error(`goal objective did not round-trip: ${goalActive.goal.objective}`);
  }
  // attach 回放要带上目标快照：芯片靠它恢复
  const withGoal = await call("session.attach", { session: created.session.id, limit: 200 });
  const replayedGoal = withGoal.events.filter((entry) => entry.event.kind === "goal").at(-1)?.event;
  if (replayedGoal?.goal?.phase !== "active") throw new Error("attach did not replay the active goal");
  console.log("goal.replay", withGoal.events.length);

  await call("goal.pause", { session: created.session.id });
  const goalPaused = await goalEvent((goal) => goal?.phase === "paused");
  console.log("goal.pause", goalPaused.goal.reason ?? "-");
  await call("goal.resume", { session: created.session.id });
  const goalResumed = await goalEvent((goal) => goal?.phase === "active");
  console.log("goal.resume", goalResumed.goal.progress?.started ?? "-");
  await call("goal.clear", { session: created.session.id });
  await goalEvent((goal) => goal === null);
  console.log("goal.clear ok");

  await call("flow.pause", { session: created.session.id });
  await call("flow.resume", { session: created.session.id });

  await call("session.delete", { session: created.session.id });
  console.log("session.delete ok");

  await call("shutdown");
  const code = await new Promise((resolve) => child.on("exit", resolve));
  console.log("exit", code, `${Date.now() - started}ms`);
  if (code !== 0) throw new Error(`adapter exited with ${code}`);
} catch (error) {
  child.kill();
  console.error("smoke failed:", error);
  process.exit(1);
}
