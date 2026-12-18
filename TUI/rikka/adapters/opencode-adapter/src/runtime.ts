import type { OpenCodeClient, PermissionRequest } from "@opencode/client";
import { BlobStore } from "./blobs.js";
import { formatCount } from "./format.js";
import { mapForm, permissionRequest, type MappedForm } from "./forms/index.js";
import type { InjectBookkeeping } from "./opencode/mcp.js";
import { catalog as modelCatalog } from "./opencode/model-catalog.js";
import { notification, type ProtocolWriter, type StatusField } from "./protocol/index.js";
import { hydrateSession as hydrateFromHistory } from "./sessions/loader.js";
import { needsRebuild, resetSession } from "./sessions/rebuild.js";
import type { EventSink, SessionState } from "./sessions/state.js";
import { SessionStore } from "./sessions/store.js";

/**
 * `session` 是 opencode 里真正发起请求的会话，`root` 是前端看到的顶层会话。
 * 子代理的审批挂到父会话上显示，回复仍按原子会话发回。
 */
export type PendingRequest =
  | { kind: "permission"; session: string; root: string; request: PermissionRequest }
  | { kind: "form"; session: string; root: string; form: MappedForm; dismissing?: boolean };

export interface RuntimeOptions {
  writer: ProtocolWriter;
  log: (message: string) => void;
  client: () => Promise<OpenCodeClient>;
}

/** 跨 RPC 与事件处理共享的运行时状态：会话注册表、待处理交互、blob。 */
export class AdapterRuntime {
  readonly store: SessionStore;
  readonly active = new Set<string>();
  /** 同会话同一时间只允许一次回退；前端侧也会拦，这里是最终防线。 */
  readonly rewinds = new Set<string>();
  readonly pending = new Map<string, PendingRequest>();
  /** 进行中的压缩：session → 压缩条目 id。分帧事件靠它归到同一条。 */
  readonly compactions = new Map<string, string>();
  readonly deleted = new Set<string>();
  readonly blobs = new BlobStore();
  /** 注入面记账：注入过的 MCP 服务器与上一次对齐的整份清单 */
  readonly inject: InjectBookkeeping = { injected: new Map(), desired: [] };
  /** 本次会话挂过的技能根；`skills.list` 据此标 `injected` */
  readonly mountedSkills = new Set<string>();
  readonly debug = process.env.OPENCODE_ADAPTER_DEBUG === "1";

  private activeLoaded = false;
  /** 事件里的会话 → 顶层会话；子代理不是独立会话，前端只认顶层。 */
  private readonly roots = new Map<string, string>();
  private readonly contextLimits = new Map<string, number>();

  constructor(private readonly options: RuntimeOptions) {
    const sink: EventSink = {
      sendEvent: (envelope) => options.writer.send(notification("event", envelope)),
      sendGlobal: (event) => options.writer.send(notification("event", { event })),
    };
    this.store = new SessionStore(sink, options.log);
  }

  get writer(): ProtocolWriter {
    return this.options.writer;
  }

  get log(): (message: string) => void {
    return this.options.log;
  }

  client(): Promise<OpenCodeClient> {
    return this.options.client();
  }

  async hydrateSession(client: OpenCodeClient, state: SessionState): Promise<void> {
    if (state.hydrated) return;
    await this.refreshActive(client);
    await hydrateFromHistory(this.store, state, client, this.active, this.blobs, this.log);
    await this.syncPending(client, state);
    await this.refreshContextLimit(client, state);
  }

  /**
   * 连接断了：连接级缓存全部作废。挂着等回复的交互先标停——重连后
   * `syncPending` 会把服务端还在的那些重新发一遍，前端不会留下点不动的卡片。
   */
  linkLost(): void {
    for (const [requestId, pending] of [...this.pending.entries()]) {
      const state = this.store.get(pending.root);
      if (state !== undefined) {
        this.store.emit(state, {
          kind: "request_cancelled",
          session: pending.root,
          request: requestId,
          reason: "session_stopped",
        });
      }
    }
    this.pending.clear();
    this.activeLoaded = false;
    this.active.clear();
    this.compactions.clear();
  }

  /**
   * 重连后对齐：连接断开期间没有事件流，拿不到的东西只能按 opencode 现状重建。
   * 只重建可能变过的会话，其余的留着旧回放——内容没变，序号也就不该动。
   */
  async rebuildAfterReconnect(client: OpenCodeClient, lostAt: number): Promise<void> {
    this.linkLost();
    let active = this.active;
    try {
      active = await this.refreshActive(client);
    } catch (error) {
      this.log(`active sessions after reconnect failed: ${String(error)}`);
    }
    let listed: any[] = [];
    try {
      listed = await this.listAllSessions(client);
    } catch (error) {
      this.log(`session list after reconnect failed: ${String(error)}`);
    }
    const infos = new Map(listed.map((info) => [info.id as string, info]));
    for (const state of this.store.all()) {
      if (!needsRebuild(state, infos.get(state.id), active, lostAt)) continue;
      try {
        await this.rebuildSession(client, state);
      } catch (error) {
        this.log(`session ${state.id}: rebuild failed: ${String(error)}`);
      }
    }
  }

  /** 单个会话重建：投影从零排一遍，断了没跑的回合按中断收尾 */
  async rebuildSession(client: OpenCodeClient, state: SessionState): Promise<void> {
    const interrupted = state.activeTurn;
    resetSession(state);
    await hydrateFromHistory(this.store, state, client, this.active, this.blobs, this.log, interrupted);
    await this.syncPending(client, state);
    await this.refreshContextLimit(client, state);
    this.restoreStatus(state);
    // 在线前端丢掉旧投影、从新的回放重新附着；只发不存，写进回放会每次 attach 回显
    this.store.signal({ kind: "notice", session: state.id, code: "stream_rebuilt", params: {} });
    this.store.emit(state, { kind: "session_updated", meta: this.store.meta(state) });
  }

  async refreshContextLimit(client: OpenCodeClient, state: SessionState): Promise<void> {
    const model = state.model;
    const directory = state.cwd ?? process.cwd();
    let limit: number | undefined;
    if (model) {
      const key = `${directory}\u0000${model.providerID}\u0000${model.id}`;
      limit = this.contextLimits.get(key);
      if (limit === undefined) {
        try {
          const catalog = await modelCatalog(client, { directory });
          const entry = catalog.find(
            (item) => item.providerID === model.providerID && item.id === model.id,
          );
          const value = entry?.limit?.context;
          if (typeof value === "number" && value > 0) {
            limit = value;
            this.contextLimits.set(key, value);
          }
        } catch (error) {
          this.log(`model catalog failed: ${String(error)}`);
        }
      }
    }
    state.contextLimit = limit;
    this.emitStatusFields(state, true);
  }

  async refreshActive(client: OpenCodeClient): Promise<Set<string>> {
    if (this.activeLoaded) return this.active;
    try {
      const map = await client.session.active();
      this.active.clear();
      for (const id of Object.keys(map)) this.active.add(id);
    } catch {
      // 服务端可能不支持 active 查询。
    }
    this.activeLoaded = true;
    return this.active;
  }

  /**
   * 把会话归到顶层会话。子代理只存在于 opencode 一侧，前端既列不出也不该看到，
   * 它的事件与审批统一挂到父会话上。
   */
  async rootOf(client: OpenCodeClient, session: string): Promise<string> {
    const known = this.roots.get(session);
    if (known !== undefined) return known;

    let root = session;
    let current = session;
    const trail: string[] = [];
    const seen = new Set<string>();
    for (;;) {
      if (seen.has(current)) {
        root = current;
        break;
      }
      seen.add(current);
      const cached = this.roots.get(current);
      if (cached !== undefined) {
        root = cached;
        break;
      }
      trail.push(current);
      let info: any;
      try {
        info = await client.session.get({ sessionID: current });
      } catch {
        // 查不到就按顶层处理：宁可多列一条，也不吞掉真实会话
        return session;
      }
      const parent = parentOf(info);
      if (parent === undefined) {
        root = current;
        break;
      }
      current = parent;
    }
    for (const id of trail) this.roots.set(id, root);
    return root;
  }

  forget(session: string): void {
    this.roots.delete(session);
    this.rewinds.delete(session);
  }

  async listAllSessions(client: OpenCodeClient): Promise<any[]> {
    const sessions = new Map<string, any>();
    let cursor: string | undefined;
    for (let page = 0; page < 10; page += 1) {
      const result = await client.session.list({
        limit: 100,
        order: "desc",
        parentID: null,
        ...(cursor === undefined ? {} : { cursor }),
      });
      for (const session of result.data ?? []) {
        if (parentOf(session) !== undefined || archived(session)) continue;
        sessions.set(session.id, session);
        this.roots.set(session.id, session.id);
      }
      const next = result.cursor?.next ?? undefined;
      if (!next || next === cursor) break;
      cursor = next;
    }
    return [...sessions.values()];
  }

  async refreshInfo(client: OpenCodeClient, state: SessionState): Promise<void> {
    try {
      const info = await client.session.get({ sessionID: state.id });
      this.store.upsertInfo(state, info, this.active.has(state.id));
      if (this.hasPending(state.id)) state.status = "waiting";
    } catch {
      // 会话可能已删除。
    }
  }

  async fetchSessionInfo(
    client: OpenCodeClient,
    session: string,
    data: any,
    created: number | undefined,
  ): Promise<any> {
    try {
      return await client.session.get({ sessionID: session });
    } catch {
      return {
        id: session,
        title: data.title,
        location: data.location,
        model: data.model,
        agent: data.agent,
        time: { updated: typeof created === "number" ? created : Date.now() },
      };
    }
  }

  async syncPending(client: OpenCodeClient, state: SessionState): Promise<void> {
    const sessions = [state.id, ...(await this.descendants(client, state.id))];
    const found = await Promise.all(
      sessions.map(async (session) => {
        const [permissions, forms] = await Promise.all([
          client.permission.list({ sessionID: session }).catch((): any[] => []),
          client.session.form.list({ sessionID: session }).catch((): any[] => []),
        ]);
        return { session, permissions, forms };
      }),
    );
    for (const { session, permissions, forms } of found) {
      for (const permission of permissions ?? []) {
        if (this.pending.has(permission.id)) continue;
        this.pending.set(permission.id, {
          kind: "permission",
          session,
          root: state.id,
          request: permission,
        });
        this.store.emit(state, {
          kind: "request",
          session: state.id,
          request: permissionRequest(permission),
        });
      }
      for (const form of forms ?? []) {
        if (this.pending.has(form.id)) continue;
        try {
          const mapped = mapForm(form);
          this.pending.set(form.id, { kind: "form", session, root: state.id, form: mapped });
          this.store.emit(state, { kind: "request", session: state.id, request: mapped.request });
        } catch {
          // 无法映射的表单不阻塞会话。
        }
      }
    }
    if (this.hasPending(state.id)) {
      this.store.setStatus(state, "waiting");
    }
  }

  /** 顶层会话下所有层级的子代理；attach 时要一并补拉它们的待审批。 */
  private async descendants(client: OpenCodeClient, root: string): Promise<string[]> {
    const found: string[] = [];
    const seen = new Set([root]);
    const queue = [root];
    while (queue.length > 0 && found.length < 200) {
      const parent = queue.shift();
      if (parent === undefined) break;
      try {
        const result = await client.session.list({ parentID: parent, order: "desc", limit: 100 });
        for (const info of result.data ?? []) {
          if (seen.has(info.id)) continue;
          seen.add(info.id);
          found.push(info.id);
          queue.push(info.id);
        }
      } catch {
        // 没有子会话或接口不支持时忽略。
      }
    }
    return found;
  }

  async cancelPending(
    client: OpenCodeClient,
    session: string,
    reason: "superseded" | "timeout" | "session_stopped" | "adapter_shutdown",
  ): Promise<void> {
    const entries = [...this.pending.entries()].filter(([, pending]) => pending.root === session);
    for (const [requestId, pending] of entries) {
      this.pending.delete(requestId);
      try {
        if (pending.kind === "permission") {
          await client.permission.reply({ sessionID: pending.session, requestID: requestId, decision: "reject" });
        } else {
          await client.session.form.cancel({ sessionID: pending.session, formID: pending.form.id });
        }
      } catch {
        // 服务端可能已经处理或过期。
      }
      const state = this.store.get(pending.root);
      if (state) {
        this.store.emit(state, { kind: "request_cancelled", session: pending.root, request: requestId, reason });
      }
    }
  }

  async cancelAllPending(reason: "adapter_shutdown"): Promise<void> {
    for (const [requestId, pending] of [...this.pending.entries()]) {
      this.pending.delete(requestId);
      const state = this.store.get(pending.root);
      if (state) {
        this.store.emit(state, { kind: "request_cancelled", session: pending.root, request: requestId, reason });
      }
    }
  }

  restoreStatus(state: SessionState): void {
    if (this.hasPending(state.id)) {
      state.status = "waiting";
    } else {
      state.status = state.activeTurn !== undefined || this.active.has(state.id) ? "working" : "idle";
    }
  }

  hasPending(session: string): boolean {
    for (const pending of this.pending.values()) {
      if (pending.root === session) return true;
    }
    return false;
  }

  emitStatusFields(state: SessionState, send: boolean): void {
    const fields: StatusField[] = [];
    const last = state.lastTokens;
    if (last) {
      const used =
        last.input + last.output + last.reasoning + last.cache.read + last.cache.write;
      const value =
        state.contextLimit === undefined
          ? formatCount(used)
          : `${formatCount(used)} / ${formatCount(state.contextLimit)}`;
      fields.push({ id: "ctx", label: "ctx", value, tone: "dim", priority: 3 });
    }
    if (typeof state.cost === "number" && state.cost > 0) {
      fields.push({ id: "cost", label: "cost", value: `$${state.cost.toFixed(4)}`, tone: "dim", priority: 2 });
    }
    const queued = [...state.inboxItems.values()].filter((item) => item.delivery === "follow_up").length;
    if (queued > 0) {
      fields.push({ id: "queued", label: "queued", value: String(queued), tone: "dim", priority: 4 });
    }
    // 同值不重发；字段归零时发空表，把状态行上的旧段清掉
    const key = fields.map((field) => `${field.id}=${field.value}`).join("|");
    if (key === state.statusKey) return;
    state.statusKey = key;
    this.store.emit(state, { kind: "status_fields", session: state.id, fields }, send);
  }
}

function parentOf(info: any): string | undefined {
  return typeof info?.parentID === "string" && info.parentID.length > 0 ? info.parentID : undefined;
}

function archived(info: any): boolean {
  return typeof info?.time?.archived === "number";
}
