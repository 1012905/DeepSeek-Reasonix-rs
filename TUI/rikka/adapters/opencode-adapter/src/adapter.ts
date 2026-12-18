import { FormAnswerError } from "./forms/index.js";
import { routeEvent } from "./events/router.js";
import { reapply } from "./opencode/mcp.js";
import { OpenCodeConnection, type AnyOpenCodeEvent } from "./opencode/connection.js";
import type { OpenCodeClient } from "@opencode/client";
import {
  businessError,
  businessErrorResponse,
  errorCode,
  errorResponse,
  response,
  RpcFailure,
  type AdapterInfo,
  type CapabilitySet,
  type InitializeParams,
  type InitializeResult,
  type Limits,
  type ProtocolWriter,
  type Request,
} from "./protocol/index.js";
import { requestHandlers } from "./rpc/index.js";
import { AdapterRuntime } from "./runtime.js";

const ADAPTER_INFO: AdapterInfo = {
  id: "opencode",
  name: "OpenCode Adapter",
  version: "0.1.0",
};

const CAPABILITIES: CapabilitySet = [
  "chat.stream",
  "chat.reasoning",
  "chat.tools",
  "chat.diff",
  "chat.images",
  "prompt.send",
  "prompt.attachments",
  "prompt.delivery",
  "interaction.approvals",
  "interaction.questions",
  // 连不上 opencode 时挂起前端等待恢复；一直连不上就请前端退出
  "interaction.suspend",
  "interaction.exit",
  "status.usage",
  "models.list",
  "models.switch",
  // 思考等级落在模型 variant 上：目录里每模型报各自的档位，切档走 switchModel
  "models.effort",
  // MCP 注入：运行时集合按目录生效，连上即入上下文；集合只在内存里，重启即失效
  "mcp.list",
  "mcp.manage",
  // 技能注入只到"挂根"这一层：opencode 的技能就是文件，写内容由前端落盘
  "skills.mount",
  // 供应商管理：写 opencode.json(c)，密钥走 OpenCode 凭据接口
  "providers.list",
  "providers.edit",
  "providers.probe",
  "agents.list",
  "agents.switch",
  "sessions.list",
  "sessions.create",
  "sessions.interrupt",
  // 打断时保留排队项：opencode 的 inbox 是独立队列，abort 不清它
  "sessions.interrupt_keep_queue",
  "sessions.park",
  "sessions.switch_running",
  "sessions.replay",
  "sessions.title",
  "sessions.delete",
  "sessions.fork",
  "sessions.compact",
  "sessions.rewind",
  "commands.invoke",
  "commands.list",
  "skills.invoke",
  "skills.list",
  "files.complete",
  "status.fields",
  // 实时用 `event.created`，回放用 `message.time.*`：都给得出
  "events.timestamp",
  // 系统提示词取自 AgentInfo.system，上下文注入取自 system / synthetic 消息
  "context.inject",
  // 目标：插件 RPC 读快照，`/goal` 命令做控制；按轮次封顶，没有 token 预算
  "goal.state",
  "goal.control",
];

const ADAPTER_LIMITS: Limits = {
  max_inflight_events_per_session: 256,
  max_blob_bytes: 16 * 1024 * 1024,
};

/** 断连先给一拍再挂起：闪断不该糊一屏加载圈 */
const OFFLINE_SUSPEND_MS = 1_000;
/** 一直连不上就退出：一分钟 */
const OFFLINE_EXIT_MS = 60_000;

/** 组合根：连接生命周期、请求分发、opencode 事件排队。 */
export class Adapter {
  private readonly runtime: AdapterRuntime;
  private readonly connection: OpenCodeConnection;
  private eventQueue: Promise<void> = Promise.resolve();
  private closed = false;
  private shutdownCode: number | undefined;
  private link: "online" | "offline" = "offline";
  private everConnected = false;
  private offlineSince = 0;
  private suspendId: string | undefined;
  private suspendSeq = 0;
  private exitId: string | undefined;
  private exitSeq = 0;
  private graceTimer: ReturnType<typeof setTimeout> | undefined;
  private exitTimer: ReturnType<typeof setTimeout> | undefined;

  constructor(
    private readonly writer: ProtocolWriter,
    private readonly log: (message: string) => void,
    private readonly onClosed: (() => void) | undefined = undefined,
  ) {
    this.connection = new OpenCodeConnection({
      log,
      onEvent: (event) => this.enqueueEvent(event),
      onConnected: (client, reconnected) => this.linkOnline(client, reconnected),
      onLost: (error) => this.linkLost(error),
    });
    this.runtime = new AdapterRuntime({
      writer,
      log,
      client: () => this.connection.ready(),
    });
  }

  get isClosed(): boolean {
    return this.closed;
  }

  get code(): number {
    return this.shutdownCode ?? 0;
  }

  async handleRequest(request: Request): Promise<void> {
    try {
      await this.dispatch(request);
    } catch (error) {
      if (error instanceof FormAnswerError) {
        this.writer.send(
          businessErrorResponse(
            request.id,
            businessError(error.message, { code: "protocol", retryable: true }),
          ),
        );
        return;
      }
      if (error instanceof RpcFailure) {
        this.writer.send(error.toResponse(request.id));
        return;
      }
      this.log(`request ${request.method} failed: ${String(error)}`);
      this.writer.send(
        errorResponse(request.id, errorCode.INTERNAL_ERROR, error instanceof Error ? error.message : String(error)),
      );
    }
  }

  async close(): Promise<void> {
    this.closed = true;
    this.clearOffline();
    await this.connection.close();
  }

  private async dispatch(request: Request): Promise<void> {
    if (request.method === "initialize") return this.initialize(request);
    if (request.method === "shutdown") return this.shutdown(request);
    const handler = requestHandlers[request.method];
    if (!handler) {
      throw new RpcFailure(errorCode.METHOD_NOT_FOUND, `unknown method \`${request.method}\``);
    }
    return handler(this.runtime, request);
  }

  private initialize(request: Request): void {
    const params = request.params as unknown as InitializeParams;
    const version = params?.protocol;
    if (
      !version ||
      typeof version.major !== "number" ||
      typeof version.minor !== "number"
    ) {
      throw new RpcFailure(errorCode.INVALID_PARAMS, "initialize.protocol is required");
    }
    if (version.major !== 2) {
      this.writer.send(
        errorResponse(request.id, errorCode.INCOMPATIBLE_VERSION, "incompatible protocol major", {
          peer: version,
          local: { major: 2, minor: 0 },
        }),
      );
      this.shutdownCode = 1;
      this.closed = true;
      this.onClosed?.();
      return;
    }
    const requested = params.limits?.max_blob_bytes;
    this.runtime.blobs.setMaxBlobBytes(
      requested && requested > 0 ? Math.min(requested, ADAPTER_LIMITS.max_blob_bytes) : ADAPTER_LIMITS.max_blob_bytes,
    );

    const result: InitializeResult = {
      protocol: { major: 2, minor: 0 },
      adapter: ADAPTER_INFO,
      capabilities: CAPABILITIES,
      limits: ADAPTER_LIMITS,
    };
    this.writer.send(response(request.id, result));

    // 连上之前就按离线计时：启动期连不上也要在一分钟后给出退出通道
    this.offlineSince = Date.now();
    this.armOffline();
    this.connection.start();
  }

  private async shutdown(request: Request): Promise<void> {
    await this.runtime.cancelAllPending("adapter_shutdown");
    this.writer.send(response(request.id, null));
    this.closed = true;
  }

  private enqueueEvent(event: AnyOpenCodeEvent): void {
    this.eventQueue = this.eventQueue
      .then(() => routeEvent(this.runtime, event))
      .catch((error) => {
        this.log(`event ${event.type} failed: ${String(error)}`);
      });
  }

  /** 断连：缓存作废，挂起前端等恢复；恢复不了就走退出 */
  private linkLost(error: unknown): void {
    this.runtime.linkLost();
    if (this.link === "offline") return;
    this.link = "offline";
    this.offlineSince = Date.now();
    this.log(`opencode offline: ${describe(error)}`);
    this.armOffline();
  }

  private armOffline(): void {
    if (this.closed || this.link === "online" || this.graceTimer !== undefined) return;
    this.graceTimer = setTimeout(() => this.suspendLink(), OFFLINE_SUSPEND_MS);
    this.exitTimer = setTimeout(() => this.exitLink(), OFFLINE_EXIT_MS);
  }

  private clearOffline(): void {
    if (this.graceTimer !== undefined) clearTimeout(this.graceTimer);
    if (this.exitTimer !== undefined) clearTimeout(this.exitTimer);
    this.graceTimer = undefined;
    this.exitTimer = undefined;
  }

  private suspendLink(): void {
    this.graceTimer = undefined;
    if (this.closed || this.link === "online") return;
    // 同 id 只更新文案：换 id 会让加载圈每轮重来一次
    const id = this.suspendId ?? `opencode-link-${++this.suspendSeq}`;
    this.suspendId = id;
    this.runtime.store.emitGlobal({
      kind: "suspend",
      id,
      title: "OpenCode",
      text: this.everConnected
        ? "与 opencode 的连接已中断，正在重连；1 分钟内未恢复将退出"
        : "正在连接 opencode 服务；1 分钟内未恢复将退出",
    });
  }

  private exitLink(): void {
    this.exitTimer = undefined;
    if (this.closed || this.link === "online") return;
    this.log("opencode did not come back within a minute; asking the client to exit");
    const id = `opencode-offline-${++this.exitSeq}`;
    this.exitId = id;
    this.runtime.store.emitGlobal({
      kind: "exit_request",
      id,
      title: "OpenCode 未连接",
      text: "opencode 断连超过 1 分钟仍未恢复，确认后退出",
    });
  }

  /** 连上：重连先按 opencode 现状重建会话，再解除挂起 */
  private async linkOnline(client: OpenCodeClient, reconnected: boolean): Promise<void> {
    this.clearOffline();
    this.link = "online";
    this.everConnected = true;
    if (reconnected && this.offlineSince > 0) {
      // 先把断连前排队的事件跑完，别和重建交叉
      await this.eventQueue;
      try {
        await this.runtime.rebuildAfterReconnect(client, this.offlineSince);
      } catch (error) {
        this.log(`rebuild after reconnect failed: ${describe(error)}`);
      }
    }
    // 服务的运行时集合活在进程里：重连（多半是服务重启）之后照清单补一遍
    if (reconnected) {
      try {
        await reapply(client, this.runtime.inject);
      } catch (error) {
        this.log(`mcp reapply after reconnect failed: ${describe(error)}`);
      }
    }
    const suspended = this.suspendId;
    if (suspended !== undefined) {
      this.suspendId = undefined;
      this.runtime.store.emitGlobal({ kind: "resume", id: suspended });
    }
    // 退出请求也撤：正好在对话框上等到服务回来，就不该再催人走
    const exiting = this.exitId;
    if (exiting !== undefined) {
      this.exitId = undefined;
      this.runtime.store.emitGlobal({ kind: "resume", id: exiting });
    }
  }
}

function describe(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}
