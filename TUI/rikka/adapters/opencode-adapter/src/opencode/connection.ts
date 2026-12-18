import { OpenCode } from "@opencode/client";
import type { OpenCodeClient } from "@opencode/client";
import { Service } from "@opencode/client/service";
import { ensureService } from "./service.js";

export interface AnyOpenCodeEvent {
  id?: string;
  type: string;
  created?: number;
  data?: any;
  durable?: { aggregateID: string; seq: number; version: number };
}

/** 一条连接：服务发现 + 客户端，`close` 收掉这条流。 */
export interface OpenCodeLink {
  client: OpenCodeClient;
  /** 订阅用的信号；`close` 之后 `next()` 必然以异常收场 */
  signal: AbortSignal;
  close: () => void;
}

export interface ConnectionHooks {
  log: (message: string) => void;
  onEvent: (event: AnyOpenCodeEvent) => void;
  /**
   * 连上（含重连）。在事件开始投递之前跑：重建会话必须赶在增量前面，
   * 否则增量落在旧状态上。
   */
  onConnected: (client: OpenCodeClient, reconnected: boolean) => Promise<void> | void;
  /** 链接断了。每次断连只报一次，之后自己按退避重试 */
  onLost: (error: unknown) => void;
  /** 覆盖默认的连接方式，测试用 */
  open?: () => Promise<OpenCodeLink>;
}

/** 服务端每 15s 写一条 keepalive 注释；静默超过这个时长按半开连接处理 */
const STALL_MS = 45_000;
const WATCHDOG_TICK_MS = 5_000;
const FIRST_RETRY_MS = 200;
const MAX_BACKOFF_MS = 30_000;

/**
 * opencode 连接。连上就订阅事件流，断了重新做服务发现并重连，直到 `close()`。
 *
 * 服务重启会换端口和密码，所以每次重连都要重新 `ensure` + `OpenCode.make`，
 * 不能只重订阅。事件流没有游标，断开期间的事件拿不回来，重建交给 `onConnected`。
 */
export class OpenCodeConnection {
  private client: OpenCodeClient | undefined;
  private release: (() => void) | undefined;
  private running = false;
  private closed = false;
  private connected = false;
  private reconnected = false;
  private failures = 0;
  private lastError: unknown;
  private firstSettle: Promise<void> | undefined;
  private settleFirst: (() => void) | undefined;
  private wake: (() => void) | undefined;

  constructor(private readonly hooks: ConnectionHooks) {}

  /**
   * 首次连接有结果才返回，启动期的 `session.list` 要等它；
   * 之后断连期间立刻失败，不跟着退避一起干等。
   */
  async ready(): Promise<OpenCodeClient> {
    if (this.closed) throw new Error("adapter is shutting down");
    if (this.connected && this.client !== undefined) return this.client;
    await this.firstSettle;
    if (this.connected && this.client !== undefined) return this.client;
    throw new Error(
      this.lastError === undefined
        ? "opencode service is not connected"
        : `opencode service is not connected: ${describe(this.lastError)}`,
    );
  }

  start(): void {
    if (this.running) return;
    this.running = true;
    this.firstSettle = new Promise((resolve) => {
      this.settleFirst = resolve;
    });
    void this.loop();
  }

  async close(): Promise<void> {
    this.closed = true;
    this.release?.();
    this.release = undefined;
    this.client = undefined;
    this.connected = false;
    this.wake?.();
    this.settle();
  }

  private settle(): void {
    const settle = this.settleFirst;
    this.settleFirst = undefined;
    settle?.();
  }

  private async loop(): Promise<void> {
    while (!this.closed) {
      try {
        await this.link();
        if (this.closed) return;
        this.dropped(new Error("opencode event stream ended"));
      } catch (error) {
        if (this.closed) return;
        this.dropped(error);
      }
      if (this.closed) return;
      await this.pause(backoff(this.failures));
    }
  }

  /** 退避可被 `close()` 打断：退出不用陪着最后一个 30s 计时 */
  private pause(ms: number): Promise<void> {
    return new Promise((resolve) => {
      const timer = setTimeout(() => {
        this.wake = undefined;
        resolve();
      }, ms);
      this.wake = () => {
        clearTimeout(timer);
        this.wake = undefined;
        resolve();
      };
    });
  }

  private async link(): Promise<void> {
    const opened = this.hooks.open === undefined ? await this.discover() : await this.hooks.open();
    let released = false;
    const release = (): void => {
      if (released) return;
      released = true;
      opened.close();
    };
    this.release = release;
    this.client = opened.client;

    let lastActivity = Date.now();
    const watchdog = setInterval(() => {
      if (Date.now() - lastActivity <= STALL_MS) return;
      this.hooks.log("opencode event stream stalled; reconnecting");
      release();
    }, WATCHDOG_TICK_MS);

    try {
      const iterator = opened.client.event
        .subscribe({
          signal: opened.signal,
          onActivity: () => {
            lastActivity = Date.now();
          },
        })
        [Symbol.asyncIterator]();

      const first = await iterator.next();
      if (first.done) throw new Error("opencode event stream ended before it was ready");
      const firstEvent = first.value as unknown as AnyOpenCodeEvent;
      if (firstEvent?.type !== "server.connected") {
        throw new Error(`unexpected opencode event \`${firstEvent?.type}\``);
      }

      this.connected = true;
      this.failures = 0;
      const reconnected = this.reconnected;
      try {
        await this.hooks.onConnected(opened.client, reconnected);
      } catch (error) {
        this.hooks.log(`opencode link ready hook failed: ${describe(error)}`);
      }
      this.reconnected = true;
      this.settle();
      this.hooks.log("opencode event stream connected");

      this.hooks.onEvent(firstEvent);
      for (;;) {
        const next = await iterator.next();
        if (next.done) return;
        this.hooks.onEvent(next.value as unknown as AnyOpenCodeEvent);
      }
    } finally {
      clearInterval(watchdog);
      release();
    }
  }

  private dropped(error: unknown): void {
    this.release?.();
    this.release = undefined;
    this.client = undefined;
    this.connected = false;
    this.failures += 1;
    this.lastError = error;
    this.settle();
    this.hooks.log(`opencode link lost: ${describe(error)}`);
    this.hooks.onLost(error);
  }

  private async discover(): Promise<OpenCodeLink> {
    const endpoint = await ensureService(this.hooks.log);
    this.hooks.log(`opencode service at ${endpoint.url}`);
    const client = OpenCode.make({
      baseUrl: endpoint.url,
      headers: Service.headers(endpoint),
    });
    const controller = new AbortController();
    return { client, signal: controller.signal, close: () => controller.abort() };
  }
}

/** 首次 200ms，翻倍到 30s：前几次要抢在服务刚起来时接上，长期离线别空转 */
function backoff(failures: number): number {
  return Math.min(FIRST_RETRY_MS * 2 ** Math.max(failures - 1, 0), MAX_BACKOFF_MS);
}

function describe(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}
