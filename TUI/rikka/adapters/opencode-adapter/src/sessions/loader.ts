import type { OpenCodeClient } from "@opencode/client";
import type { BlobStore } from "../blobs.js";
import type { SessionState } from "./state.js";
import type { SessionStore } from "./store.js";
import { emitBlock, emitInjection, reasoningElapsed, subagentBlock, thinkingBlock } from "./blocks.js";
import { childSessionOf, isSubagentTool, recordChild } from "./delegation.js";
import { emitToolDiffs } from "./diffs.js";
import { messageHistory } from "./history.js";
import { rememberInboxItem, skillNamesOf } from "./inbox.js";
import { attachmentsFromFiles } from "./attachments.js";
import { emitSystemPrompt } from "./system.js";
import { emitToolResult, keyFieldOf, toolArguments } from "./tool.js";
import { addUsage, hasUsage, zeroUsage } from "./usage.js";
import { mapErrorCode } from "../opencode/errors.js";
import type { Usage } from "../protocol/index.js";
import { fetchGoal } from "../opencode/goal.js";

export async function hydrateSession(
  store: SessionStore,
  state: SessionState,
  client: OpenCodeClient,
  active: Set<string>,
  blobs: BlobStore,
  log: (message: string) => void,
  /** 断连时正在跑的回合；它没有完成时刻就按中断收尾，不能伪装成完成 */
  interrupted?: string,
): Promise<void> {
  if (state.hydrated) return;
  if (state.hydrating) {
    await state.hydrating;
    return;
  }
  state.hydrating = doHydrate(store, state, client, active, blobs, log, interrupted).finally(() => {
    state.hydrating = undefined;
  });
  await state.hydrating;
}

async function doHydrate(
  store: SessionStore,
  state: SessionState,
  client: OpenCodeClient,
  active: Set<string>,
  blobs: BlobStore,
  log: (message: string) => void,
  interrupted: string | undefined,
): Promise<void> {
  try {
    const info = await client.session.get({ sessionID: state.id });
    store.upsertInfo(state, info, active.has(state.id));
    await emitSystemPrompt(store, state, client, log, false);
    // 目标快照是一条会话级事件：attach 时补一次 `get`，之后靠 `changed` 续
    const goal = await fetchGoal(client, state.id);
    store.emit(state, { kind: "goal", session: state.id, goal }, false);
    const messages = await messageHistory(client, state.id);
    const children = await listChildSessions(client, state.id);
    await synthesize(store, state, client, messages, blobs, active.has(state.id), children, interrupted);
    await hydrateInbox(state, client);
    state.hydrated = true;
  } catch (error) {
    log(`session ${state.id}: history hydration failed: ${String(error)}`);
    // 静默失败会让人以为会话被清空了；至少留一条说明。
    store.emit(state, {
      kind: "notice",
      session: state.id,
      code: "opencode.history_failed",
      params: { message: error instanceof Error ? error.message : String(error) },
    });
    state.hydrated = true;
  }
}

/** 待投递项也是会话状态：附着或重启后先补一次 list，投递事件才不会因为没见过 enqueued 而缺项 */
async function hydrateInbox(state: SessionState, client: OpenCodeClient): Promise<void> {
  try {
    const items = await client.session.inbox.list({ sessionID: state.id });
    for (const item of items) {
      if (typeof item?.id === "string") rememberInboxItem(state, item.id, item);
    }
  } catch {
    // 老服务没有 inbox 列表：没有待投递项可补
  }
}

/**
 * 把历史消息重建成与实时流同一套事件。
 *
 * 回放要还原的是「实时里看得到的东西」，所以内容块一律由共用的发射函数产出；
 * 这里只管回合边界、顺序与用量。逐条 await 让 seq 与实时同序，
 * 图片的读取顺序因此也是历史顺序。
 */
async function synthesize(
  store: SessionStore,
  state: SessionState,
  client: OpenCodeClient,
  messages: any[],
  blobs: BlobStore,
  isActive: boolean,
  children: ChildSession[],
  interrupted?: string,
): Promise<void> {
  let turn: { id: string; usage: Usage; endedAt?: number; completed?: number } | undefined;
  // 子会话按归属对到父调用：回放要还原同一棵树，挂错卡就多出一片平地
  const delegated = assignChildren(messages, children);

  const finish = (completed: boolean) => {
    if (!turn) return;
    // 断连时在跑的回合：历史里没有完成时刻、服务端也不在跑它，就是被掐断了。
    // 直接当完成收尾会让失败回合在转录里看起来一切正常。
    if (completed && interrupted === turn.id && turn.completed === undefined) {
      store.emit(
        state,
        {
          kind: "turn_failed",
          session: state.id,
          turn: turn.id,
          error: {
            code: "cancelled",
            message: "opencode connection lost",
            retryable: true,
            session: state.id,
            turn: turn.id,
          },
          ...(turn.endedAt === undefined ? {} : { ended_at_ms: turn.endedAt }),
        },
        false,
        turn.endedAt,
      );
      turn = undefined;
      state.status = "idle";
      return;
    }
    if (completed || !isActive) {
      store.emit(
        state,
        {
          kind: "turn_completed",
          session: state.id,
          turn: turn.id,
          ...(hasUsage(turn.usage) ? { usage: turn.usage } : {}),
          ...(turn.endedAt === undefined ? {} : { ended_at_ms: turn.endedAt }),
        },
        false,
        turn.endedAt,
      );
    } else {
      state.activeTurn = turn.id;
      state.status = "working";
    }
    turn = undefined;
  };

  for (const message of messages) {
    switch (message.type) {
      case "user": {
        if (turn) finish(true);
        turn = { id: message.id, usage: zeroUsage() };
        const at = timeOf(message.time?.created);
        store.emit(
          state,
          { kind: "turn_started", session: state.id, turn: turn.id },
          false,
          at,
        );
        const text = message.text ?? "";
        const attachments = attachmentsFromFiles(state.id, message.files, blobs);
        const skills = skillNamesOf(message.skills);
        store.emit(
          state,
          {
            kind: "user_message",
            session: state.id,
            turn: turn.id,
            text,
            delivery: "steer",
            ...(attachments === undefined ? {} : { attachments }),
            ...(skills === undefined ? {} : { skills }),
          },
          false,
          at,
        );
        break;
      }
      case "assistant": {
        const created = timeOf(message.time?.created);
        if (!turn) {
          turn = { id: message.id, usage: zeroUsage() };
          store.emit(
            state,
            { kind: "turn_started", session: state.id, turn: turn.id },
            false,
            created,
          );
        }
        for (const [index, part] of (message.content ?? []).entries()) {
          if (part.type === "text") {
            if (typeof part.text === "string" && part.text.length > 0) {
              emitBlock(store, state, turn.id, { kind: "text", text: part.text }, false, created);
            }
          } else if (part.type === "reasoning") {
            if (typeof part.text === "string" && part.text.length > 0) {
              emitBlock(
                store,
                state,
                turn.id,
                thinkingBlock(`${message.id}:${part.id ?? index}`, part.text, reasoningElapsed(part)),
                false,
                timeOf(part.time?.created) ?? created,
              );
            }
          } else if (part.type === "tool") {
            await emitTool(
              store,
              state,
              turn.id,
              part,
              blobs,
              created,
              client,
              delegated.get(String(part.id ?? "")),
            );
          }
        }
        if (message.tokens) {
          state.lastTokens = message.tokens;
          addUsage(turn.usage, message.tokens);
        }
        if (typeof message.cost === "number") turn.usage.cost_usd = (turn.usage.cost_usd ?? 0) + message.cost;
        // 回合的落款时刻取最后一条助手消息的完成时间，缺失时退回创建时间。
        if (typeof message.time?.completed === "number") turn.completed = message.time.completed;
        const ended = message.time?.completed ?? message.time?.created;
        if (typeof ended === "number") turn.endedAt = ended;
        if (message.error) {
          store.emit(
            state,
            {
              kind: "turn_failed",
              session: state.id,
              turn: turn.id,
              error: {
                code: mapErrorCode(message.error),
                message: message.error.message ?? "opencode turn failed",
                retryable: false,
                session: state.id,
                turn: turn.id,
              },
              ...(turn.endedAt === undefined ? {} : { ended_at_ms: turn.endedAt }),
            },
            false,
            turn.endedAt,
          );
          turn = undefined;
          state.status = "idle";
        }
        break;
      }
      case "idle": {
        finish(true);
        break;
      }
      case "system": {
        // `system` 消息没有实时事件，只在历史里补块；没有活动回合就没有落点
        const activeTurn = turn?.id ?? state.activeTurn;
        const text = typeof message.text === "string" ? message.text : "";
        if (activeTurn && text.length > 0) {
          emitBlock(store, state, activeTurn, {
            kind: "context",
            source: contextSource(message),
            text,
          }, false, timeOf(message.time?.created));
        }
        break;
      }
      case "synthetic": {
        const text = typeof message.text === "string" ? message.text : "";
        // 目标续跑是插件注入的上下文：另起回合收下，回合里只落一条注入，
        // 和实时路径同一口径；其它合成消息照旧当注入处理
        if (goalSourced(message) && text.length > 0) {
          if (turn) finish(true);
          turn = { id: message.id, usage: zeroUsage() };
          const at = timeOf(message.time?.created);
          store.emit(
            state,
            { kind: "turn_started", session: state.id, turn: turn.id },
            false,
            at,
          );
          emitInjection(store, state, turn.id, text, "goal", false, at);
          break;
        }
        // 实时的 `session.synthetic` 事件走同一条落点：没回合就退回通知
        emitInjection(
          store,
          state,
          turn?.id ?? state.activeTurn,
          text,
          contextSource(message),
          false,
          timeOf(message.time?.created),
        );
        break;
      }
      case "compaction": {
        const running = message.status === "running";
        const failed = message.status === "failed";
        const summary = typeof message.summary === "string" && message.summary.length > 0
          ? message.summary
          : undefined;
        store.emit(
          state,
          {
            kind: "compaction",
            session: state.id,
            compaction: {
              id: String(message.id),
              reason: message.reason === "auto" ? "auto" : "manual",
              status: running ? "running" : failed ? "failed" : "completed",
              ...(summary === undefined ? {} : { summary }),
              ...(failed
                ? {
                    error: {
                      code: mapErrorCode(message.error),
                      message: String(message.error?.message ?? "compaction failed"),
                      retryable: false,
                      session: state.id,
                    },
                  }
                : {}),
            },
          },
          false,
          timeOf(message.time?.created),
        );
        break;
      }
    }
  }

  if (turn) finish(!isActive);
}

async function emitTool(
  store: SessionStore,
  state: SessionState,
  turn: string,
  part: any,
  blobs: BlobStore,
  created: number | undefined,
  client: OpenCodeClient,
  childId?: string,
): Promise<void> {
  const status = part.state?.status;
  emitBlock(
    store,
    state,
    turn,
    {
      kind: "tool_call",
      call_id: part.id,
      name: part.name,
      arguments: toolArguments(
        String(part.name ?? ""),
        part.state?.input,
        state.cwd,
        status === "streaming",
      ),
      key_field: keyFieldOf(part.name, part.state?.input),
    },
    false,
    // 工具自己的开始时刻缺失时退回所属助手消息的时刻，至少时钟还在
    timeOf(part.state?.time?.start) ?? created,
  );
  // 子代理：先声明归属，再把它那一路的工具补进来，最后才是父卡自己的结果
  if (childId !== undefined) {
    // 归属同时记回会话状态，水合之后到达的子活动才有父卡可挂
    recordChild(state, childId, part.id, turn);
    emitBlock(
      store,
      state,
      turn,
      subagentBlock(childId, part.id),
      false,
      timeOf(part.state?.time?.start) ?? created,
    );
    await emitChildHistory(store, state, turn, blobs, client, childId);
  }
  if (status === "completed") {
    const end = timeOf(part.state?.time?.end);
    await emitToolResult(
      store,
      state,
      turn,
      blobs,
      {
        callId: part.id,
        name: String(part.name ?? ""),
        input: part.state?.input,
        content: part.state.content ?? [],
      },
      false,
      end,
    );
    emitToolDiffs(store, state, turn, String(part.id ?? ""), part.state?.metadata, false, end);
  } else if (status === "error") {
    await emitToolResult(
      store,
      state,
      turn,
      blobs,
      {
        callId: part.id,
        content: part.state.content ?? [],
        error: String(part.state.error?.message ?? "tool failed"),
      },
      false,
      timeOf(part.state?.time?.end),
    );
  }
}

/** 插件注入的目标提示词都带 `metadata.source = "goal"` */
export function goalSourced(message: any): boolean {
  return message?.metadata?.source === "goal";
}

/** 一个直接子会话：回放按创建时刻把它对到父调用 */
interface ChildSession {
  id: string;
  createdAt?: number;
}

/** 水合时最多补几条子会话的历史：再多就只留父卡自己的结果，不拖慢附着 */
const MAX_CHILD_SESSIONS = 32;

/** 顶层的子会话清单；服务端不支持或没有子会话时返回空表，回放照常 */
async function listChildSessions(
  client: OpenCodeClient,
  parent: string,
): Promise<ChildSession[]> {
  try {
    const listed = await client.session.list({ parentID: parent, order: "desc", limit: 100 });
    const out: ChildSession[] = [];
    for (const info of listed.data ?? []) {
      if (typeof info?.id !== "string" || info.id.length === 0) continue;
      if (out.length >= MAX_CHILD_SESSIONS) break;
      const created = timeOf(info.time?.created);
      out.push(created === undefined ? { id: info.id } : { id: info.id, createdAt: created });
    }
    return out;
  } catch {
    return [];
  }
}

/**
 * 子会话 → 父调用：metadata 里的 sessionId 最可靠，先认它；
 * 其余按子会话的创建时刻落进子代理调用的时间窗，一次调用只认一个子会话。
 * 还没结束的调用没有上界；窗口叠在一起时认最近开始的那次
 */
function assignChildren(messages: any[], children: ChildSession[]): Map<string, string> {
  const assigned = new Map<string, string>();
  if (children.length === 0) return assigned;
  const known = new Set(children.map((child) => child.id));
  const parts: any[] = [];
  for (const message of messages) {
    if (message.type !== "assistant") continue;
    for (const part of message.content ?? []) {
      if (part.type === "tool" && typeof part.id === "string") parts.push(part);
    }
  }
  const used = new Set<string>();
  for (const part of parts) {
    const id = childSessionOf(part.state?.metadata);
    if (id === undefined || used.has(id) || !known.has(id)) continue;
    assigned.set(part.id, id);
    used.add(id);
  }
  for (const child of children) {
    if (used.has(child.id) || child.createdAt === undefined) continue;
    let candidate: any;
    let candidateStart = Number.NEGATIVE_INFINITY;
    for (const part of parts) {
      if (assigned.has(part.id) || !isSubagentTool(String(part.name ?? ""))) continue;
      const start = timeOf(part.state?.time?.start);
      if (start === undefined || child.createdAt < start) continue;
      const end = timeOf(part.state?.time?.end);
      if (end !== undefined && child.createdAt > end) continue;
      if (start > candidateStart) {
        candidate = part;
        candidateStart = start;
      }
    }
    if (candidate === undefined) continue;
    assigned.set(candidate.id, child.id);
    used.add(child.id);
  }
  return assigned;
}

/** 子代理那一路的工具：只补工具类块，文本与思考不上树（与实时同一口径） */
async function emitChildHistory(
  store: SessionStore,
  state: SessionState,
  turn: string,
  blobs: BlobStore,
  client: OpenCodeClient,
  childId: string,
): Promise<void> {
  let messages: any[];
  try {
    messages = await messageHistory(client, childId);
  } catch {
    return;
  }
  for (const message of messages) {
    if (message.type !== "assistant") continue;
    const created = timeOf(message.time?.created);
    for (const part of message.content ?? []) {
      if (part.type === "tool") {
        await emitChildPart(store, state, turn, blobs, childId, part, created);
      }
    }
  }
}

async function emitChildPart(
  store: SessionStore,
  state: SessionState,
  turn: string,
  blobs: BlobStore,
  childId: string,
  part: any,
  created: number | undefined,
): Promise<void> {
  const callId = String(part.id ?? "");
  const name = String(part.name ?? "");
  if (callId.length === 0 || name.length === 0) return;
  const status = part.state?.status;
  emitBlock(
    store,
    state,
    turn,
    {
      kind: "tool_call",
      call_id: callId,
      name,
      arguments: toolArguments(name, part.state?.input, state.cwd, status === "streaming"),
      key_field: keyFieldOf(name, part.state?.input),
    },
    false,
    timeOf(part.state?.time?.start) ?? created,
    childId,
  );
  if (status === "completed") {
    await emitToolResult(
      store,
      state,
      turn,
      blobs,
      { callId, name, input: part.state?.input, content: part.state.content ?? [] },
      false,
      timeOf(part.state?.time?.end),
      childId,
    );
    emitToolDiffs(
      store,
      state,
      turn,
      callId,
      part.state?.metadata,
      false,
      timeOf(part.state?.time?.end),
      childId,
    );
  } else if (status === "error") {
    await emitToolResult(
      store,
      state,
      turn,
      blobs,
      {
        callId,
        content: part.state.content ?? [],
        error: String(part.state.error?.message ?? "tool failed"),
      },
      false,
      timeOf(part.state?.time?.end),
      childId,
    );
  }
}

function contextSource(message: any): string {
  const description = typeof message.description === "string" ? message.description.trim() : "";
  return description.length > 0 ? description : String(message.type ?? "");
}

/** provider 的时间戳一律按毫秒认；缺失就不带，前端按无时长处理 */
function timeOf(value: unknown): number | undefined {
  return typeof value === "number" && Number.isFinite(value) ? value : undefined;
}
