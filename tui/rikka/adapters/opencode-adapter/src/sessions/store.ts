import type {
  AdapterEvent,
  EventNotification,
  ReplayEvent,
  SessionMeta,
  SessionStatus,
} from "../protocol/index.js";
import { modelKey, normalizeModel, type EventSink, type SessionState } from "./state.js";
import { zeroUsage } from "./usage.js";

const MAX_REPLAY_EVENTS = 50_000;
const MAX_QUEUED_EVENTS = 10_000;

export class SessionStore {
  private sessions = new Map<string, SessionState>();
  /** 正在转发的 provider 事件时刻；路由期间发出的事件沿用它 */
  private stamp: number | undefined;

  constructor(
    private readonly sink: EventSink,
    private readonly log: (message: string) => void,
  ) {}

  get(id: string): SessionState | undefined {
    return this.sessions.get(id);
  }

  all(): SessionState[] {
    return [...this.sessions.values()];
  }

  ensure(id: string): SessionState {
    let state = this.sessions.get(id);
    if (!state) {
      state = {
        id,
        title: id,
        status: "idle",
        updatedAt: Date.now(),
        seq: 0,
        replay: [],
        turnUsage: zeroUsage(),
        hydrated: false,
        createdEmitted: false,
        paused: false,
        queued: [],
        emittedPromptIds: new Set(),
        inboxAttachments: new Map(),
        inboxItems: new Map(),
        statusKey: "",
        streamed: new Set(),
        reasoningStarted: new Map(),
        reasoningSegments: new Map(),
        messageTurns: new Map(),
        toolCalls: new Map(),
        childSessions: new Map(),
        children: new Map(),
        childToolCalls: new Map(),
        boundCalls: new Set(),
        childSteps: new Map(),
      };
      this.sessions.set(id, state);
    }
    return state;
  }

  drop(id: string): void {
    this.sessions.delete(id);
  }

  setStatus(state: SessionState, status: SessionStatus): boolean {
    if (state.status === status) return false;
    state.status = status;
    state.updatedAt = Date.now();
    return true;
  }

  meta(state: SessionState): SessionMeta {
    return {
      id: state.id,
      title: state.title,
      ...(state.cwd === undefined ? {} : { cwd: state.cwd }),
      status: state.status,
      updated_at_ms: state.updatedAt,
      ...(state.model === undefined ? {} : { model: modelKey(state.model) }),
      ...(state.agent === undefined ? {} : { agent: state.agent }),
      // 只有显式选过的档位才上报；跟随默认的会话不带这一段
      ...(state.model?.variant === undefined ? {} : { effort: state.model.variant }),
    };
  }

  /** 路由一个 provider 事件时记下它的时刻；离开时清空 */
  mark(at: number | undefined): void {
    this.stamp = at;
  }

  emit(state: SessionState, event: AdapterEvent, send = true, at?: number): number {
    state.seq += 1;
    const seq = state.seq;
    let actual = event;
    if (event.kind === "content_delta") {
      actual = { ...event, seq };
    }
    // 回放/水合给不出时刻就省略，由前端按无时长处理；只有实时事件才补当下
    const atMs = at ?? (send ? (this.stamp ?? Date.now()) : undefined);
    const clock = atMs === undefined ? {} : { at_ms: atMs };
    const envelope: EventNotification = { seq, ...clock, event: actual };
    state.replay.push({ seq, ...clock, event: actual });
    if (state.replay.length > MAX_REPLAY_EVENTS) {
      state.replay.splice(0, state.replay.length - MAX_REPLAY_EVENTS);
    }

    if (!send) return seq;

    if (state.paused && actual.kind === "content_delta") {
      state.queued.push(envelope);
      if (state.queued.length > MAX_QUEUED_EVENTS) {
        state.queued.shift();
        this.log(`session ${state.id}: dropped an old delta while flow-paused`);
      }
      return seq;
    }

    this.sink.sendEvent(envelope);
    return seq;
  }

  emitGlobal(event: AdapterEvent): void {
    this.sink.sendGlobal(event);
  }

  /** 控制信号：只发给在线端，`seq` 恒 0，不进 replay 也不占序号 */
  signal(event: AdapterEvent): void {
    this.sink.sendEvent({ seq: 0, event });
  }

  flush(state: SessionState): void {
    if (state.queued.length === 0) return;
    const queued = state.queued;
    state.queued = [];
    for (const envelope of queued) this.sink.sendEvent(envelope);
  }

  page(
    state: SessionState,
    cursor: number | undefined,
    limit: number,
  ): { events: ReplayEvent[]; nextCursor?: string } {
    const after = cursor ?? 0;
    const available = state.replay.filter((event) => event.seq > after);
    const events = available.slice(0, limit);
    const last = events.at(-1);
    const nextCursor =
      available.length > events.length && last !== undefined ? String(last.seq) : undefined;
    return {
      events,
      ...(nextCursor === undefined ? {} : { nextCursor }),
    };
  }

  upsertInfo(state: SessionState, info: any, active = false): void {
    state.title = typeof info.title === "string" && info.title.length > 0 ? info.title : state.title;
    const directory = info.location?.directory;
    if (typeof directory === "string") state.cwd = directory;
    if (info.model) state.model = normalizeModel(info.model);
    if (typeof info.agent === "string") state.agent = info.agent;
    if (info.tokens) state.tokens = info.tokens;
    if (typeof info.cost === "number") state.cost = info.cost;
    if (typeof info.time?.updated === "number") state.updatedAt = info.time.updated;
    state.status = active || state.activeTurn !== undefined ? "working" : "idle";
  }
}
