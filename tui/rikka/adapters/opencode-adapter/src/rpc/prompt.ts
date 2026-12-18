import { apiFailure } from "../opencode/errors.js";
import {
  businessError,
  invalidParams,
  response,
  type BlobRef,
  type PromptDelivery,
  type Request,
} from "../protocol/index.js";
import type { AdapterRuntime } from "../runtime.js";
import { zeroUsage } from "../sessions/usage.js";
import { failActiveTurn } from "../sessions/turns.js";
import { parseDelivery, requireString } from "./params.js";

function deliveryFor(value: PromptDelivery): "steer" | "queue" {
  return value === "follow_up" ? "queue" : "steer";
}

interface StartInput {
  session: string;
  text: string;
  delivery: PromptDelivery;
  /** 附在这次回合上的技能 id；空表示普通提示词 */
  skills?: ReadonlyArray<{ id: string }>;
  /** 回显给前端的技能名；`@skill:<name>` 展示用 */
  skillNames?: string[];
  /** 上行附件引用；字节已经由 `blob.put` 推到 BlobStore */
  attachments?: BlobRef[];
}

export async function prompt(runtime: AdapterRuntime, request: Request): Promise<void> {
  await startPrompt(runtime, request, {
    session: requireString(request.params, "session"),
    text: requireString(request.params, "text"),
    delivery: parseDelivery(request.params.delivery),
    attachments: parseAttachments(request.params.attachments),
  });
}

/**
 * 一个回合的入口：`prompt` 与 `skill.invoke` 共用。
 * 技能只是把 `skills` 附在同一份 inbox 项上，回合、投递与回显都不另算一套
 */
async function startPrompt(
  runtime: AdapterRuntime,
  request: Request,
  input: StartInput,
): Promise<void> {
  const { session, text, delivery, attachments = [], skillNames = [] } = input;
  const client = await runtime.client();
  const state = runtime.store.ensure(session);
  await runtime.hydrateSession(client, state);
  state.retryAttempt = undefined;
  // 字节已在上行时收齐：引用读不回来就整条拒绝，不做「先收下再补」
  const files = attachments.map((ref) => {
    const bytes = runtime.blobs.read(ref.id);
    if (bytes === undefined || bytes.length !== ref.size) {
      throw businessError(`attachment \`${ref.id}\` was not uploaded`, { session });
    }
    return {
      uri: `data:${ref.mime};base64,${bytes.toString("base64")}`,
      source: { type: "inline" as const },
      ...(ref.name === undefined ? {} : { name: ref.name }),
    };
  });
  // 字节已经换成 data: URI 交给 opencode；回显仍用前端给的这批引用
  const attachmentFields = attachments.length === 0 ? {} : { attachments };

  const previousTurn = state.activeTurn;
  // 空闲没有可注入或可打断的执行：排队与打断都折成直接发送
  const actual: PromptDelivery = previousTurn === undefined ? "steer" : delivery;
  if (actual === "interrupt" && previousTurn !== undefined) {
    state.interruptTarget = { turn: previousTurn, message: "superseded by a new prompt" };
    try {
      await client.session.interrupt({ sessionID: session });
    } catch (error) {
      state.interruptTarget = undefined;
      runtime.log(`session ${session}: interrupt before prompt failed: ${String(error)}`);
    }
    failActiveTurn(runtime.store, state, {
      code: "cancelled",
      message: "superseded by a new prompt",
      retryable: false,
      session,
      turn: previousTurn,
    });
  }

  // 空正文（只加载技能）没有可对的正文；带技能时靠 pendingSkills 认领回显
  const skillFields = skillNames.length > 0 ? { skills: skillNames } : {};
  state.pendingPrompt = text.length > 0 ? text : undefined;
  state.pendingSkills = skillNames.length > 0 ? skillNames : undefined;
  state.pendingAttachments = attachments.length === 0 ? undefined : attachments;
  const inbox = await client
    .session.prompt({
      sessionID: session,
      text,
      delivery: deliveryFor(actual),
      ...(files.length === 0 ? {} : { files }),
      ...(input.skills === undefined ? {} : { skills: input.skills }),
    })
    .finally(() => {
      state.pendingPrompt = undefined;
      state.pendingSkills = undefined;
      state.pendingAttachments = undefined;
    });
  const inboxId = inbox.id;
  // 投递事件可能比应答先到：它已经落成这条消息，回显不再补发
  const deliveredFirst = state.emittedPromptIds.delete(inboxId);

  if (actual === "follow_up") {
    // 投递事件要等本回合收尾才来；引用先按 inbox id 留到那时
    if (!deliveredFirst && attachments.length > 0) {
      state.inboxAttachments.set(inboxId, attachments);
    }
    runtime.emitStatusFields(state, true);
    runtime.writer.send(response(request.id, { turn: inboxId }));
    return;
  }
  if (deliveredFirst) {
    runtime.writer.send(response(request.id, { turn: state.activeTurn ?? previousTurn ?? inboxId }));
    return;
  }

  if (previousTurn !== undefined && state.activeTurn === previousTurn) {
    runtime.store.setStatus(state, "working");
    runtime.store.emit(state, { kind: "session_updated", meta: runtime.store.meta(state) });
    if (text.length > 0 || skillNames.length > 0) {
      runtime.store.emit(state, {
        kind: "user_message",
        session,
        turn: previousTurn,
        text,
        delivery: actual,
        ...attachmentFields,
        ...skillFields,
      });
    }
    state.emittedPromptIds.add(inboxId);
    runtime.writer.send(response(request.id, { turn: previousTurn }));
    return;
  }
  if (previousTurn !== undefined) {
    // 回合已经收尾（打断，或等应答期间跑完）：新回合由投递事件按消息 id 开
    runtime.writer.send(response(request.id, { turn: inboxId }));
    return;
  }

  const turn = inboxId;
  state.activeTurn = turn;
  state.turnUsage = zeroUsage();
  runtime.store.setStatus(state, "working");
  runtime.store.emit(state, { kind: "session_updated", meta: runtime.store.meta(state) });
  runtime.store.emit(state, { kind: "turn_started", session, turn });
  if (text.length > 0 || skillNames.length > 0) {
    runtime.store.emit(state, {
      kind: "user_message",
      session,
      turn,
      text,
      delivery: actual,
      ...attachmentFields,
      ...skillFields,
    });
  }
  state.emittedPromptIds.add(inboxId);
  runtime.writer.send(response(request.id, { turn }));
}

export async function interrupt(runtime: AdapterRuntime, request: Request): Promise<void> {
  const session = requireString(request.params, "session");
  const keepQueue = request.params.keep_queue === true;
  const client = await runtime.client();
  const state = runtime.store.ensure(session);
  await runtime.hydrateSession(client, state);
  state.retryAttempt = undefined;
  state.interruptTarget = { turn: state.activeTurn ?? null, message: "turn cancelled" };
  try {
    await client.session.interrupt({ sessionID: session });
  } catch (error) {
    state.interruptTarget = undefined;
    runtime.log(`session ${session}: interrupt failed: ${String(error)}`);
  }
  await runtime.cancelPending(client, session, "superseded");
  runtime.active.delete(session);
  failActiveTurn(runtime.store, state, {
    code: "cancelled",
    message: "turn cancelled",
    retryable: false,
    session,
  });
  if (!keepQueue) {
    await clearQueuedItems(runtime, client, session, state);
  }
  runtime.store.setStatus(state, "idle");
  runtime.store.emit(state, { kind: "session_updated", meta: runtime.store.meta(state) });
  runtime.writer.send(response(request.id, null));
}

/**
 * 打断并清空排队：opencode 的 inbox 独立于执行，abort 不会带走待投递项。
 * 只取消非 steer 的项——steer 属于刚结束的回合，服务端会自己处理
 */
async function clearQueuedItems(
  runtime: AdapterRuntime,
  client: Awaited<ReturnType<AdapterRuntime["client"]>>,
  session: string,
  state: Awaited<ReturnType<AdapterRuntime["store"]["ensure"]>>,
): Promise<void> {
  try {
    const items = await client.session.inbox.list({ sessionID: session });
    for (const item of items) {
      const id = typeof item?.id === "string" ? item.id : undefined;
      if (id === undefined) continue;
      if ((item as { delivery?: unknown }).delivery === "steer") continue;
      try {
        await client.session.inbox.cancel({ sessionID: session, inboxID: id });
        state.inboxItems.delete(id);
        state.inboxAttachments.delete(id);
        state.emittedPromptIds.delete(id);
      } catch (error) {
        runtime.log(`session ${session}: cancel inbox item ${id} failed: ${String(error)}`);
      }
    }
    runtime.emitStatusFields(state, true);
  } catch (error) {
    runtime.log(`session ${session}: list inbox failed: ${String(error)}`);
  }
}

/**
 * 请求一次上下文压缩。opencode 把它当入队项处理，结果走
 * `session.compaction.*` 事件，所以应答只表示请求已被接受。
 */
export async function sessionCompact(runtime: AdapterRuntime, request: Request): Promise<void> {
  const session = requireString(request.params, "session");
  const delivery = parseDelivery(request.params.delivery);
  const client = await runtime.client();
  const state = runtime.store.ensure(session);
  await runtime.hydrateSession(client, state);
  if (delivery === "interrupt") {
    state.interruptTarget = { turn: state.activeTurn ?? null, message: "turn cancelled" };
    try {
      await client.session.interrupt({ sessionID: session });
    } catch (error) {
      state.interruptTarget = undefined;
      runtime.log(`session ${session}: interrupt before compact failed: ${String(error)}`);
    }
  }
  try {
    await client.session.compact({ sessionID: session, delivery: deliveryFor(delivery) });
  } catch (error) {
    throw apiFailure(error, session);
  }
  runtime.writer.send(response(request.id, null));
}

/**
 * 触发一次技能：按名字在会话的 skill 目录里找 id，再附到同一个回合入口。
 * 名字与 id 在 opencode 里可以不同（id 取目录名），所以两边都认
 */
export async function skillInvoke(runtime: AdapterRuntime, request: Request): Promise<void> {
  const session = requireString(request.params, "session");
  const skill = requireString(request.params, "skill");
  const text = typeof request.params.text === "string" ? request.params.text : "";
  const delivery = parseDelivery(request.params.delivery);
  const client = await runtime.client();
  const state = runtime.store.get(session);
  if (!state) throw businessError(`unknown session \`${session}\``, { session });
  const listed = await client.skill.list({
    ...(state.cwd === undefined ? {} : { location: { directory: state.cwd } }),
  });
  const known = (listed.data ?? []).find(
    (entry: { id?: unknown; name?: unknown }) => entry.name === skill || entry.id === skill,
  );
  if (!known || typeof known.id !== "string") {
    throw businessError(`unknown skill \`${skill}\``, { session });
  }
  // 展示用规范名：opencode 的 Skill.Info 有 name 用 name，缺失退回用户敲的名字
  const name = typeof known.name === "string" && known.name.trim().length > 0 ? known.name : skill;
  await startPrompt(runtime, request, {
    session,
    text,
    delivery,
    skills: [{ id: known.id }],
    skillNames: [name],
  });
}

function parseAttachments(value: unknown): BlobRef[] {
  if (value === undefined || value === null) return [];
  if (!Array.isArray(value)) throw invalidParams("attachments must be an array");
  return value.map((entry) => {
    const record = entry as Record<string, unknown> | null;
    const id = record?.id;
    const mime = record?.mime;
    const size = record?.size;
    const sha256 = record?.sha256;
    if (
      typeof id !== "string" ||
      id.length === 0 ||
      typeof mime !== "string" ||
      mime.length === 0 ||
      typeof size !== "number" ||
      !Number.isInteger(size) ||
      size < 0 ||
      typeof sha256 !== "string" ||
      sha256.length === 0
    ) {
      throw invalidParams("invalid attachment ref");
    }
    return {
      id,
      mime,
      size,
      sha256,
      ...(typeof record?.name === "string" ? { name: record.name } : {}),
    };
  });
}

export const promptHandlers = {
  prompt,
  "skill.invoke": skillInvoke,
  "session.interrupt": interrupt,
  "session.compact": sessionCompact,
};
