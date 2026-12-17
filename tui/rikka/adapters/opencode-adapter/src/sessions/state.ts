import type {
  AdapterEvent,
  BlobRef,
  EventNotification,
  PromptDelivery,
  ReplayEvent,
  SessionStatus,
  TokenUsageInfo,
  Usage,
} from "../protocol/index.js";

export interface EventSink {
  sendEvent(envelope: EventNotification): void;
  sendGlobal(event: AdapterEvent): void;
}

export interface ModelRef {
  providerID: string;
  id: string;
  variant?: string;
}

/// 与前端的 `tui_model::DEFAULT_EFFORT` 对齐：跟随 provider 默认，不产生 variant
export const DEFAULT_EFFORT = "default";

/// Wire identity of a model, variant excluded: the shell picks a base model and
/// the thinking level travels in `SessionMeta.effort`.
export function modelKey(model: ModelRef): string {
  return `${model.providerID}/${model.id}`;
}

/// OpenCode reports an implicit `default` variant for sessions that never picked
/// one; it means "follow the provider default", so it is not an explicit level.
export function normalizeModel(model: ModelRef): ModelRef {
  return model.variant === undefined || model.variant === DEFAULT_EFFORT ? baseModel(model) : model;
}

/// Two refs are the same pick only when the variant matches too: `high` → `low`
/// keeps the model but still has to produce a `session_updated`.
export function sameModel(left: ModelRef | undefined, right: ModelRef): boolean {
  return (
    left !== undefined && modelKey(left) === modelKey(right) && variantOf(left) === variantOf(right)
  );
}

export function baseModel(model: ModelRef): ModelRef {
  return { providerID: model.providerID, id: model.id };
}

function variantOf(model: ModelRef): string | undefined {
  return model.variant === DEFAULT_EFFORT ? undefined : model.variant;
}

export interface ToolCallInfo {
  name: string;
  input: unknown;
}

/** 已入队、尚未投递的 inbox 项：文本、入队时定下的档位、是否插件合成 */
export interface InboxItem {
  text: string;
  delivery: PromptDelivery;
  /** 这次投递附带的技能名；回显 `@skill:<name>` 用 */
  skills?: string[];
  /** 合成项（目标续跑、压缩提示等）：投递后落成注入，不冒充用户消息 */
  synthetic?: boolean;
  /** 合成项的来源，目前只有目标的 `goal` 需要单独标记 */
  source?: string;
}

export interface SessionState {  id: string;
  title: string;
  cwd?: string;
  status: SessionStatus;
  updatedAt: number;
  model?: ModelRef;
  agent?: string;
  /** 最近一次上报的系统提示词，用来避免重复发送同一段 */
  systemText?: string;
  /** 最近一次已经通知过的重试 attempt；同一次重试的两个事件只留一条通知 */
  retryAttempt?: number;
  tokens?: TokenUsageInfo;
  lastTokens?: TokenUsageInfo;
  contextLimit?: number;
  cost?: number;
  seq: number;
  replay: ReplayEvent[];
  activeTurn?: string;
  turnUsage: Usage;
  hydrated: boolean;
  createdEmitted: boolean;
  hydrating?: Promise<void>;
  paused: boolean;
  queued: EventNotification[];
  /**
   * 已经落成 user_message 的 inbox id。本地接受 prompt 时的回显与 provider 的
   * 投递事件谁先到就由谁发，另一方按这个集合跳过，保证同一条消息只出现一次
   */
  emittedPromptIds: Set<string>;
  /** 在途 prompt 的正文，用来让投递事件认出本地消息（请求串行，一次只有一个） */
  pendingPrompt?: string;
  /** 在途 prompt 的技能名；空任务只加载技能时也靠它认领回显 */
  pendingSkills?: string[];
  /** 在途 prompt 的附件引用：投递事件抢在应答前时按它原样回显 */
  pendingAttachments?: BlobRef[];
  /** 已排队消息的附件引用，按 inbox id 取；投递晚到时回显用 */
  inboxAttachments: Map<string, BlobRef[]>;
  inboxItems: Map<string, InboxItem>;
  /** 上次上报的状态字段指纹；同值不重发，空表用来清掉旧字段 */
  statusKey: string;
  streamed: Set<string>;
  /** reasoning 段开始时刻，键是段标识；收尾时换算成耗时。 */
  reasoningStarted: Map<string, number>;
  /** assistantMessageID → 当前活跃的 reasoning 段标识。 */
  reasoningSegments: Map<string, string>;
  /** 助手消息归属的回合：迟到的收尾帧按它回填，不能另起回合 */
  messageTurns: Map<string, string>;
  /**
   * 工具调用的名称与原始入参，成功帧按 call_id 取回；write 的正文也来自这里。
   * 名字先随 `session.tool.input.started` 落到这里，入参要等 `session.tool.called`
   */
  toolCalls: Map<string, ToolCallInfo>;
  /**
   * 本进程请求过 interrupt 时记下要打断的回合（null 表示当时没有回合）
   * 与约定的收尾文案。执行收尾事件只认它：目标已经收尾或换成新回合时，
   * 事件属于旧执行，不能顺手关掉正在跑的新回合。
   */
  interruptTarget?: { turn: string | null; message: string };
  /** 见过的子会话：id → 父会话与代理名。子代理再开子代理时只记不转发 */
  childSessions: Map<string, ChildSessionInfo>;
  /** 已绑定到父调用的子会话：id → 父调用与所属回合，活动按它挂进子树 */
  children: Map<string, ChildBinding>;
  /** 子会话里每个调用的名称与原始入参，键是 `${子会话}:${调用}`；两个子会话的 id 会撞 */
  childToolCalls: Map<string, ToolCallInfo>;
  /** 已经认过子代理的父调用：一个调用只挂一个子会话 */
  boundCalls: Set<string>;
  /** 子会话已经走过的步数：父卡过程帧的序号 */
  childSteps: Map<string, number>;
}

export interface ChildSessionInfo {
  /** 直接父会话；不是顶层的后代不转发 */
  parent?: string;
  agent?: string;
  title?: string;
  /** 服务端记录的创建时刻，回放按它把子会话对到父调用 */
  createdAt?: number;
}

export interface ChildBinding {
  callId: string;
  turn: string;
}
