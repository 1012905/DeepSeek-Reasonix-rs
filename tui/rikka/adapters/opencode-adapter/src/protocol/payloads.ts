import type { AdapterError } from "./jsonrpc.js";

// ---- protocol payloads ----

export interface SessionMeta {
  id: string;
  title: string;
  cwd?: string;
  status: SessionStatus;
  updated_at_ms: number;
  model?: string;
  agent?: string;
  effort?: string;
}

export interface ModelSpec {
  id: string;
  label: string;
  /// 供应商 id；选择器按它分节
  provider?: string;
  description?: string;
  is_default: boolean;
  /// 该模型可选的思考等级 id；省略表示没有可调档位
  efforts?: string[];
}

export interface AgentSpec {
  id: string;
  label: string;
  description?: string;
  is_default: boolean;
}

export type SessionStatus = "idle" | "working" | "waiting" | "error";

export interface BlobRef {
  id: string;
  mime: string;
  size: number;
  sha256: string;
  name?: string;
}

export interface Usage {
  input_tokens: number;
  /** 缓存命中的输入；不报缓存的适配器省略 */
  cache_hit_tokens?: number;
  /** 未命中缓存的输入，含写入缓存的新 token */
  cache_miss_tokens?: number;
  output_tokens: number;
  cost_usd?: number;
}

/** 会话 token 的统计口径；`reported` 才带 `usage` */
export type UsageMode = "reported" | "accumulate" | "estimate";

export interface UiOption {
  id: string;
  label: string;
  description?: string;
  destructive: boolean;
}

export type UiFieldKind = "text" | "multiline" | "bool" | "select";

export interface UiField {
  id: string;
  label: string;
  kind: UiFieldKind;
  required: boolean;
  default?: unknown;
  options?: UiOption[];
  placeholder?: string;
  max_len?: number;
  /** select 的取值是数组 */
  multiple?: boolean;
  /** select 也接受 options 之外的自由回答 */
  custom?: boolean;
  /** 选项上方的一行说明；与 placeholder 分开 */
  description?: string;
}

export type RequestKind = "approval" | "question" | "plan_review" | "select" | "confirm" | "form";

export interface UiRequest {
  id: string;
  kind: RequestKind;
  title: string;
  body: string;
  options: UiOption[];
  custom: boolean;
  fields?: UiField[];
  expires_at_ms?: number;
}

export interface StatusField {
  id: string;
  label: string;
  value: string;
  tone: "dim" | "normal" | "accent" | "success" | "warning" | "error";
  priority: number;
}

export interface CommandSpec {
  name: string;
  description: string;
  args_hint?: string;
}

export interface CompletionItem {
  value: string;
  label: string;
  detail?: string;
  kind: "file" | "directory";
}

/** 一个可触发的技能；`name` 是用户输入 `/skill:<name>` 时写的那一段。
 *  后四项是注入管理面的元数据，报得出才填 */
export interface SkillSpec {
  name: string;
  description: string;
  when_to_use?: string;
  scope?: "project" | "user";
  enabled?: boolean;
  injected?: boolean;
  path?: string;
}

export type McpTransport = "stdio" | "http" | "sse";

/** 清单里的一条，也是注入时传下去的形状 */
export interface McpServerSpec {
  id: string;
  transport: McpTransport;
  command?: string;
  args?: string[];
  env?: Record<string, string>;
  url?: string;
  headers?: Record<string, string>;
  /** 缺省为启用；false 表示登记但不连接 */
  enabled?: boolean;
}

export type McpStatus = "connected" | "pending" | "failed" | "disabled" | "needs_auth";

/** agent 侧的一行投影；拿不到的字段省略 */
export interface McpState {
  id: string;
  status: McpStatus;
  title?: string;
  tools?: number;
  error?: string;
}

export interface McpListResult {
  servers: McpState[];
}

/** `mcp.apply`：适配器自己管理的那一份的整份快照，缺的即删除 */
export interface McpApplyParams {
  servers: McpServerSpec[];
}

export interface McpApplyResult {
  servers: McpState[];
}

/** `skill.mount`：`mounted: false` 注销该根 */
export interface SkillMountParams {
  path: string;
  mounted: boolean;
}

export type DiffStatus = "added" | "deleted" | "modified";

export type ContentBlock =
  | { kind: "text"; text: string }
  | { kind: "thinking"; segment: string; text: string; elapsed_ms?: number }
  | { kind: "tool_call"; call_id: string; name: string; arguments: string; key_field?: string }
  | { kind: "tool_result"; call_id: string; output: string; is_error: boolean }
  | {
      kind: "diff";
      call_id?: string;
      path: string;
      patch: string;
      status: DiffStatus;
      additions?: number;
      deletions?: number;
    }
  | { kind: "image"; blob: BlobRef; call_id?: string }
  | { kind: "file_ref"; path: string }
  | {
      kind: "file_content";
      call_id?: string;
      path: string;
      text: string;
      start_line?: number;
      truncated?: boolean;
    }
  | { kind: "notice"; code: string; params: Record<string, string> }
  /** 注入给模型的上下文文本；来源缺省表示未分类 */
  | { kind: "context"; source?: string; text: string }
  /** 工具执行中的过程帧：只改写折叠行的结果预览，终态由 `tool_result` 取代 */
  | { kind: "tool_progress"; call_id: string; text: string }
  /** 子代理声明：登记归属，本身不产生可见行 */
  | { kind: "subagent"; id: string; parent_call_id?: string }
  /** 归属包装：里面的块发生在 `delegate` 指向的子代理内部 */
  | { kind: "delegated"; delegate: string; block: ContentBlock };

export type PromptDelivery = "steer" | "follow_up" | "interrupt";

export type GoalPhase = "active" | "paused" | "blocked" | "complete";

/** 进度两形态互斥，上限都可以缺 */
export type GoalProgress =
  | { kind: "rounds"; started: number; max?: number }
  | { kind: "budget"; tokens_used: number; token_budget?: number; time_used_s?: number };

export interface GoalState {
  id: string;
  objective: string;
  phase: GoalPhase;
  label?: string;
  reason?: string;
  progress?: GoalProgress;
}

export interface AdapterInfo {
  id: string;
  name: string;
  version: string;
}

export type CapabilitySet = string[];

export interface Limits {
  max_inflight_events_per_session: number;
  max_blob_bytes: number;
}

export interface InitializeParams {
  protocol: { major: number; minor: number };
  client: { name: string; version: string };
  limits: Limits;
}

export interface InitializeResult {
  protocol: { major: number; minor: number };
  adapter: AdapterInfo;
  capabilities: CapabilitySet;
  limits: Limits;
}

export interface SessionCreateParams {
  cwd?: string;
  model?: string;
  agent?: string;
  effort?: string;
  title?: string;
}

export interface SessionAttachParams {
  session: string;
  cursor?: string;
  limit?: number;
}

export interface PromptParams {
  session: string;
  text: string;
  delivery: PromptDelivery;
  /** 上行附件；字节已由 `blob.put` 推到适配器，这里只带引用 */
  attachments?: BlobRef[];
}

/** `blob.put` 请求：分块推一份附件字节，收齐后 `prompt` 才能引用 */
export interface BlobPutParams {
  session: string;
  blob: string;
  mime: string;
  size: number;
  sha256: string;
  name?: string;
  offset: number;
  bytes_b64: string;
}

export interface BlobPutResult {
  /** 整份收齐并核对通过时省略 */
  next_offset?: number;
}

/** `skills.list` 请求；会话可选：有会话按会话的 cwd，没有（落地页）按 `cwd` */
export interface SkillsListParams {
  session?: string;
  cwd?: string;
}

export interface SkillsListResult {
  skills: SkillSpec[];
}

/** `skill.invoke` 请求；`text` 允许空串，表示只加载技能 */
export interface SkillInvokeParams {
  session: string;
  skill: string;
  text: string;
  delivery?: PromptDelivery;
}

/** `session.compact` 请求；应答为 null，进度走 `compaction` 事件。 */
export interface SessionCompactParams {
  session: string;
  delivery: PromptDelivery;
}

/** `session.rewind` 请求；删掉 `at` 这一轮及之后的全部回合，应答为 null。 */
export interface SessionRewindParams {
  session: string;
  at: string;
}

export type CompactionReason = "manual" | "auto";

export type CompactionStatus = "running" | "completed" | "failed";

/** 一次上下文压缩。`id` 稳定，前端按它把多帧归成一条正文条目。 */
export interface CompactionState {
  id: string;
  reason: CompactionReason;
  status: CompactionStatus;
  summary?: string;
  tokens_before?: number;
  tokens_after?: number;
  error?: AdapterError;
}

export interface TokenUsageInfo {
  input: number;
  output: number;
  reasoning: number;
  cache: { read: number; write: number };
}

export type AdapterEvent =
  | { kind: "initialized"; adapter: AdapterInfo; capabilities: CapabilitySet }
  | { kind: "capabilities_changed"; capabilities: CapabilitySet }
  | { kind: "session_created"; meta: SessionMeta }
  | { kind: "session_updated"; meta: SessionMeta }
  | { kind: "session_removed"; session: string }
  | { kind: "session_rewound"; session: string; at: string }
  | { kind: "system_prompt"; session: string; text: string }
  | { kind: "turn_started"; session: string; turn: string }
  | {
      kind: "user_message";
      session: string;
      turn: string;
      text: string;
      delivery: PromptDelivery;
      /** 随这条消息上行的附件引用；只回显，不重传字节 */
      attachments?: BlobRef[];
      /** 技能触发回显的技能名；`text` 只留任务正文 */
      skills?: string[];
    }
  | { kind: "content_delta"; session: string; turn: string; seq: number; block: ContentBlock }
  | { kind: "turn_completed"; session: string; turn: string; usage?: Usage; ended_at_ms?: number }
  | { kind: "turn_failed"; session: string; turn: string; error: AdapterError; ended_at_ms?: number }
  | { kind: "request"; session: string; request: UiRequest }
  | { kind: "request_cancelled"; session: string; request: string; reason: "dismissed" | "superseded" | "timeout" | "session_stopped" | "adapter_shutdown" }
  | { kind: "request_resolved"; session: string; request: string; value: unknown }
  | { kind: "compaction"; session: string; compaction: CompactionState }
  | { kind: "todos"; session: string; todos: unknown[] }
  | { kind: "subagents"; session: string; subagents: unknown[] }
  | { kind: "status_fields"; session: string; fields: StatusField[] }
  /** 会话 token 的统计口径；`reported` 下 `usage` 是会话累计总量 */
  | { kind: "status_usage"; session: string; mode: UsageMode; usage?: Usage }
  /** 整份快照；`goal` 为 `null` 即清除 */
  | { kind: "goal"; session: string; goal: GoalState | null }
  | { kind: "notice"; session?: string; code: string; params: Record<string, string> }
  /** 全屏挂起：与 `resume` 按 `id` 配对，同 id 重发只更新文案 */
  | { kind: "suspend"; id: string; title?: string; text: string }
  | { kind: "resume"; id: string }
  /** 请求退出：模态确认，确认后走正常退出路径，没有取消 */
  | { kind: "exit_request"; id: string; title?: string; text: string }
  | { kind: "error"; error: AdapterError }
  | { kind: "exited"; code?: number };

export interface EventNotification {
  seq?: number;
  /** 适配器发出该事件的墙钟时刻（毫秒）；给不出就省略 */
  at_ms?: number;
  event: AdapterEvent;
}

export interface ReplayEvent {
  seq: number;
  /** 回放条目的时刻；没有就省略，前端按无时长处理 */
  at_ms?: number;
  event: AdapterEvent;
}

export function totalTokens(tokens: TokenUsageInfo | undefined): number {
  if (!tokens) return 0;
  return tokens.input + tokens.output + tokens.reasoning + tokens.cache.read + tokens.cache.write;
}
