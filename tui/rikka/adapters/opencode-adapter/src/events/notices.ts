import { emitInjection } from "../sessions/blocks.js";
import { inboxDelivery, rememberInboxItem } from "../sessions/inbox.js";
import { completeActiveTurn, ensureTurn } from "../sessions/turns.js";
import type { EventHandler } from "./context.js";

/**
 * 目标续跑的消息 id：实时事件不带消息 id，读最近一页历史找回刚落地的那条合成消息。
 * 找不到就退回注入路径——正文不能丢。
 */
async function syntheticTurn(
  client: { message: { list: (input: any) => Promise<{ data: any[] }> } },
  sessionID: string,
  text: string,
): Promise<string | undefined> {
  try {
    const page = await client.message.list({ sessionID, limit: 20, order: "desc" });
    const match = page.data.find(
      (message) => message?.type === "synthetic" && message?.metadata?.source === "goal" && message?.text === text,
    );
    const id = match?.id;
    return typeof id === "string" && id.length > 0 ? id : undefined;
  } catch {
    return undefined;
  }
}

export const noticeEventHandlers: Record<string, EventHandler> = {
  "session.synthetic": async ({ runtime, state, client, data }) => {
    const text = String(data.text ?? "");
    if (text.length === 0) return;
    const description = typeof data.description === "string" ? data.description.trim() : "";
    // 目标续跑是插件注入的上下文：另起回合收下，正文里只落一条注入，不冒充用户消息
    if (data.metadata?.source === "goal") {
      const turn = await syntheticTurn(client, state.id, text);
      if (turn !== undefined) {
        if (state.activeTurn !== undefined) completeActiveTurn(runtime.store, state);
        const opened = ensureTurn(runtime.store, state, turn);
        emitInjection(runtime.store, state, opened, text, "goal");
        return;
      }
    }
    emitInjection(
      runtime.store,
      state,
      state.activeTurn,
      text,
      description.length > 0 ? description : "synthetic",
    );
  },

  "session.skill.activated": ({ runtime, session, state, data }) => {
    runtime.store.emit(state, {
      kind: "notice",
      session,
      code: "opencode.skill",
      params: { name: String(data.name ?? "") },
    });
  },

  "session.shell.started": ({ runtime, session, state }) => {
    runtime.store.emit(state, {
      kind: "notice",
      session,
      code: "opencode.shell",
      params: { stage: "started" },
    });
  },

  "session.shell.ended": ({ runtime, session, state }) => {
    runtime.store.emit(state, {
      kind: "notice",
      session,
      code: "opencode.shell",
      params: { stage: "ended" },
    });
  },

  "session.inbox.enqueued": ({ runtime, state, data }) => {
    rememberInboxItem(state, String(data.inboxID), data.item);
    runtime.emitStatusFields(state, true);
  },

  "session.inbox.delivered": ({ runtime, session, state, data }) => {
    const inboxID = String(data.inboxID);
    const item = state.inboxItems.get(inboxID);
    state.inboxItems.delete(inboxID);
    // 排队消息的附件按 inbox id 存着；先取出来，后面不论走哪个分支都不再留
    const queuedAttachments = state.inboxAttachments.get(inboxID);
    state.inboxAttachments.delete(inboxID);
    // 接受 prompt 的回显已经发过这条消息
    if (state.emittedPromptIds.delete(inboxID)) {
      runtime.emitStatusFields(state, true);
      return;
    }
    const text = item?.text ?? "";
    // 空正文的 skill 触发仍有用户消息：带技能名的回显只显示 `@skill:<name>`
    const pending = text.length > 0 ? state.pendingPrompt === text : state.pendingSkills !== undefined;
    const pendingSkills = pending ? state.pendingSkills : undefined;
    const skills = item?.skills ?? pendingSkills;
    const hasSkills = skills !== undefined && skills.length > 0;
    if (text.length === 0 && !hasSkills) {
      runtime.emitStatusFields(state, true);
      return;
    }
    // 插件合成项没有对应的用户消息：目标续跑另起回合收下，正文只落一条注入，
    // 内容帧才有回合可归；不这么做，续跑的文字与工具帧全被丢掉，只能等 attach 回放。
    // 其余合成项（压缩提示之类）不冒充用户发言，也不另起回合
    if (item?.synthetic) {
      if (item.source === "goal") {
        if (state.activeTurn !== undefined) completeActiveTurn(runtime.store, state);
        const turn = ensureTurn(runtime.store, state, inboxID);
        emitInjection(runtime.store, state, turn, text, "goal");
        runtime.store.setStatus(state, "working");
        runtime.store.emit(state, { kind: "session_updated", meta: runtime.store.meta(state) });
      }
      runtime.emitStatusFields(state, true);
      return;
    }
    const turn = ensureTurn(runtime.store, state, inboxID);
    // 排队消息按 inbox id 存了原引用；在途 prompt 的投递抢在应答前时，按正文认出它
    const attachments = queuedAttachments ?? (pending ? state.pendingAttachments : undefined);
    runtime.store.emit(state, {
      kind: "user_message",
      session,
      turn,
      text,
      delivery: item?.delivery ?? "steer",
      ...(attachments === undefined || attachments.length === 0 ? {} : { attachments }),
      ...(hasSkills ? { skills } : {}),
    });
    // 本地 prompt 的应答还没回来：记下 id，让随后的回显跳过
    if (pending) {
      state.emittedPromptIds.add(inboxID);
    }
    runtime.store.setStatus(state, "working");
    runtime.store.emit(state, { kind: "session_updated", meta: runtime.store.meta(state) });
    runtime.emitStatusFields(state, true);
  },

  "session.inbox.delivery.changed": ({ runtime, state, data }) => {
    const item = state.inboxItems.get(String(data.inboxID));
    if (!item) return;
    item.delivery = inboxDelivery(data.delivery);
    runtime.emitStatusFields(state, true);
  },

  "session.inbox.cancelled": ({ runtime, session, state, data }) => {
    const inboxID = String(data.inboxID);
    state.emittedPromptIds.delete(inboxID);
    state.inboxItems.delete(inboxID);
    state.inboxAttachments.delete(inboxID);
    runtime.emitStatusFields(state, true);
    runtime.store.emit(state, {
      kind: "notice",
      session,
      code: "opencode.inbox",
      params: { stage: "cancelled" },
    });
  },
};
