/**
 * Agent 公共类型：会话消息、工具、插件、快照、事件与可观测记录
 */
import type { CodeRuntime, CodeRuntimeConstraints, JsonValue } from '@rikka-agentjs/code-runtime'
import type {
	ContentPart,
	FinishReason,
	GenerationOptions,
	ImageDetail,
	LLM,
	LLMConfig,
	Message,
	MessageContent,
	ModelCapabilities,
	ToolCall,
	Usage,
} from '@rikka-agentjs/llms'
import type * as z from 'zod/v4'

import type { Agent } from './Agent'
import type { VirtualFilesConfig } from './files/types'

export type {
	ContentPart,
	GenerationOptions,
	ImageDetail,
	JsonValue,
	LLMConfig,
	MessageContent,
	ModelCapabilities,
	Usage,
}

/** 图片附件输入，send 时转为 image part */
export interface ImageInput {
	url: string
	mimeType?: string
	detail?: ImageDetail
}

/** 视觉上下文图片：尺寸只用于轨迹展示，不进入 wire */
export interface VisualContextImage extends ImageInput {
	width?: number
	height?: number
}

/** 每次 LLM 请求前按需取图的视觉上下文来源 */
export interface VisualContextSource {
	label: string
	provide: () => VisualContextImage | null | Promise<VisualContextImage | null>
}

/** 轨迹里的视觉上下文记录，不保存图片内容 */
export interface VisualContextInfo {
	label: string
	width?: number
	height?: number
	injected: boolean
}

/** 一轮用户输入：文本必需，图片可选 */
export interface UserInput {
	text: string
	images?: ImageInput[]
}

/** 会话消息，全部 JSON 可序列化，宿主可直接持久化 */
export type AgentMessage =
	| {
			id: string
			role: 'system'
			content: string
			/** 由压缩摘要生成的系统消息 */
			source?: 'compression'
			createdAt: number
	  }
	| { id: string; role: 'user'; content: MessageContent; createdAt: number }
	| {
			id: string
			role: 'assistant'
			content: string | null
			toolCalls?: ToolCall[]
			reasoning?: string
			/** 被中止或中途失败、未写完的 assistant 回答 */
			interrupted?: boolean
			createdAt: number
	  }
	| {
			id: string
			role: 'tool'
			toolCallId: string
			content: string
			isError?: boolean
			createdAt: number
	  }

export interface ToolOutput {
	content?: string
	value?: JsonValue
}

export interface ToolContext {
	signal: AbortSignal
	callId: string
}

export interface Tool<T = unknown> {
	description: string
	inputSchema: z.ZodType<T>
	outputSchema?: z.ZodType
	execute(args: T, ctx: ToolContext): Promise<ToolOutput>
	destructive?: boolean
	readOnly?: boolean
}

/** code 程序内可直接调用的命名空间方法 */
export interface CodeApiMethod<T = unknown> {
	description: string
	inputSchema: z.ZodType<T>
	outputSchema?: z.ZodType
	execute(args: T, ctx: ToolContext): Promise<JsonValue>
}

/** code 程序内的命名空间；可嵌套，方法名与命名空间名同一层不能重名 */
export interface CodeApiNamespace {
	name: string
	description?: string
	methods?: Record<string, CodeApiMethod<any>>
	namespaces?: readonly CodeApiNamespace[]
}

export interface ApprovalRequest {
	id: string
	tool: string
	args: unknown
	description?: string
}

export interface AgentPlugin {
	name: string
	systemPrompt?: string
	tools?: Record<string, Tool>
	context?: () => string | null | Promise<string | null>
	setup?(agent: Agent): void
	dispose?(): void
}

/** 动态上下文来源，label 用于轨迹归因 */
export interface ContextSource {
	label: string
	provide: () => string | null | Promise<string | null>
}

export interface AgentConfig {
	llm: LLMConfig | LLM
	systemPrompt?: string | (() => string)
	tools?: Record<string, Tool>
	/** code 模式下的额外命名空间，如 termgrid.canvas.*；native 模式忽略 */
	codeApis?: readonly CodeApiNamespace[]
	/** 视觉上下文来源；每次请求前按需取图，只在模型支持视觉时调用 */
	visualContexts?: readonly VisualContextSource[]
	plugins?: AgentPlugin[]
	contexts?: ContextSource[]
	presentation?: 'native' | 'code'
	codeRuntime?: CodeRuntime
	/** code 模式下每次成功调用向输出追加一行 `全名: ok` */
	codeCallOutput?: boolean
	/** code 模式下的虚拟文件；仅 presentation 'code' 可用 */
	files?: VirtualFilesConfig
	maxStepsPerTurn?: number
	stream?: boolean
	approve?: (request: ApprovalRequest) => Promise<boolean>
	compression?: CompressionConfig
	generation?: GenerationOptions
	initialMessages?: AgentMessage[]
	trace?: TraceConfig
}

/** 轨迹采集配置，构造期一次生效 */
export interface TraceConfig {
	/** 默认 true；关闭后不保留任何记录与原文 */
	enabled?: boolean
	/** 默认 false；开启后保留 wire 请求与响应文本 */
	captureRaw?: boolean
	/** 保留的最近轮次数，默认 20，超限丢弃最旧 */
	maxTurns?: number
	/** 单个 step 的原始文本合计字节上限，request 优先分配，默认 256KB */
	maxBytesPerStep?: number
}

/** 压缩策略，构造与 setCompression 共用 */
export interface CompressionConfig {
	/** 触发阈值，取值 (0, 1]，默认 0.8 */
	threshold?: number
	/** 保留的最近完整轮次，默认 2 */
	keepRecentTurns?: number
}

export interface AgentModelInfo {
	model: string
	capabilities: ModelCapabilities
	reasoning?: string
	generation?: GenerationOptions
	baseURL: string
	hasApiKey: boolean
}

/** 失败分类，UI 据此决定是否提供重试入口 */
export interface AgentErrorInfo {
	code: string
	message: string
	retryable: boolean
	status?: number
}

export type PromptSource = 'base' | 'plugin' | 'context' | 'code-sdk'

/** 系统提示词的一段，来源与文本一起保留，供轨迹展示；组装后不再修改 */
export interface PromptSegment {
	readonly source: PromptSource
	readonly label: string
	readonly text: string
}

/** 一次组装出的系统提示词；值对象，创建时即冻结 */
export interface ComposedPrompt {
	readonly text: string
	readonly segments: readonly PromptSegment[]
}

/**
 * 当前上下文占用视图
 *
 * `estimatedTokens` 含最近一次组装的系统提示词与全部历史消息，估算而非精确计数
 */
export interface ContextUsage {
	estimatedTokens: number
	contextWindow: number
	/** `estimatedTokens / contextWindow`，可能大于 1 */
	ratio: number
	threshold: number
	/** 历史中的 user 轮次数 */
	turns: number
	/** 是否还有可压缩的完整轮次 */
	compressible: boolean
	/** 按角色拆分；system 含系统提示词与压缩摘要 */
	byRole: Record<'system' | 'user' | 'assistant' | 'tool', number>
}

export interface CompressOptions {
	force?: boolean
	keepRecentTurns?: number
}

export interface CompressResult {
	changed: boolean
	beforeTokens: number
	afterTokens: number
	droppedMessages: number
	/** 被摘要或丢弃的原文，不进入上下文，供轨迹归档 */
	archived: AgentMessage[]
	/** 摘要正文，仅在摘要成功时存在 */
	summary?: string
	usage?: Usage
	warning?: string
}

/** replaceMessages 的可选项：usage 用于恢复对应会话的累计用量 */
export interface ReplaceMessagesOptions {
	usage?: Usage
}

export interface AgentStreamingDraft {
	messageId: string
	text: string
	reasoning?: string
}

export type AgentActivity =
	| { type: 'thinking' }
	| { type: 'executing'; tool: string; args: unknown }
	| { type: 'executed'; tool: string; args: unknown; durationMs: number; isError: boolean }
	| { type: 'retrying'; attempt: number; maxAttempts: number }
	| { type: 'compressing' }
	| { type: 'warning'; message: string }
	| { type: 'error'; message: string }

export type TurnStopReason = 'completed' | 'stopped' | 'max-steps' | 'error'

export interface TurnResult {
	stopReason: TurnStopReason
	message: string
}

/** 单个工具的展示信息 */
export interface AgentToolInfo {
	name: string
	description: string
	readOnly: boolean
	destructive: boolean
	/** destructive 且宿主提供 approve 时才为 true */
	approval: boolean
	/** 是否直接出现在模型请求的 tools 里 */
	modelFacing: boolean
	/** code 模式下能否在程序内通过 tools.name 调用 */
	codeCallable: boolean
}

/** code 呈现的执行环境 */
export interface AgentCodeInfo {
	language: 'javascript'
	isolation: 'inline' | 'worker'
	retainsState: boolean
	/** 运行时自述的默认执行约束；未声明时为 null */
	constraints: CodeRuntimeConstraints | null
	/** 代码内可调用的方法全名，如 tools.echo、termgrid.canvas.get */
	bindings: readonly string[]
	/** 绑定根命名空间，如 tools、termgrid */
	namespaces: readonly string[]
}

export interface AgentPluginInfo {
	name: string
	systemPrompt: boolean
	tools: readonly string[]
	context: boolean
}

/** 当前运行环境的只读视图，由 Agent 内部维护 */
export interface AgentEnvironment {
	presentation: 'native' | 'code'
	tools: readonly AgentToolInfo[]
	code: AgentCodeInfo | null
	plugins: readonly AgentPluginInfo[]
	contexts: readonly string[]
	/** 配置的视觉上下文来源 label */
	visualContexts: readonly string[]
	runtime: {
		maxStepsPerTurn: number
		stream: boolean
		compression: { threshold: number; keepRecentTurns: number }
	}
	/** 最近一次实际组装的系统提示词；首次请求前为 null */
	prompt: ComposedPrompt | null
}

export interface AgentSnapshot {
	status: 'idle' | 'running'
	messages: readonly AgentMessage[]
	streaming: { messageId: string; text: string; reasoning?: string } | null
	activity: AgentActivity | null
	pendingApproval: ApprovalRequest | null
	usage: Usage
	context: ContextUsage
	lastTurn: TurnResult | null
	model: AgentModelInfo | null
	environment: AgentEnvironment
	error: AgentErrorInfo | null
}

/** 流式增量，`textDelta` 与 `reasoningDelta` 为本次新增内容 */
export interface AgentStreamDelta {
	messageId: string
	textDelta?: string
	reasoningDelta?: string
	turnId: string
	stepId: string
}

export interface ToolCallEvent {
	id: string
	name: string
	args: unknown
	nested: boolean
	turnId: string
	stepId: string
	/** code 程序内调用时，指向 run_code 的 call id */
	parentId?: string
}

export interface ToolResultEvent {
	id: string
	name: string
	content: string
	isError: boolean
	durationMs: number
	nested: boolean
	turnId: string
	stepId: string
	parentId?: string
}

export interface TurnStartEvent {
	turnId: string
	userMessageId: string
}

export interface TurnEndEvent {
	turnId: string
	result: TurnResult
}

/** 一次 LLM 请求发出前派发，携带本步输入与提示词分段 */
export interface LLMRequestEvent {
	turnId: string
	stepId: string
	prompt: ComposedPrompt
	messageCount: number
	toolCount: number
}

/** 一次 LLM 请求成功、usage 与消息写入 snapshot 后派发 */
export interface LLMResponseEvent {
	turnId: string
	stepId: string
	usage: Usage
	finishReason: FinishReason
	durationMs: number
}

/** 压缩完成后派发；原文不随事件传输，只给条数，UI 需要内容时读 `CompressResult.archived` */
export interface CompressionEvent {
	turnId?: string
	beforeTokens: number
	afterTokens: number
	archivedCount: number
	usage?: Usage
}

export interface TraceToolCall {
	id: string
	parentId?: string
	name: string
	args: unknown
	content?: string
	isError: boolean
	durationMs: number
	nested: boolean
	startedAt: number
	endedAt?: number
}

export interface TraceCompression {
	id: string
	beforeTokens: number
	afterTokens: number
	summary: string
	/** 被摘要掉的原文，不进入上下文 */
	archived: AgentMessage[]
	usage?: Usage
}

export interface TraceStep {
	id: string
	turnId: string
	index: number
	startedAt: number
	endedAt?: number
	prompt: ComposedPrompt
	request: {
		messages: Message[]
		toolCount: number
		generation?: GenerationOptions
		/** 本步注入的视觉上下文摘要；图片内容不进轨迹 */
		visualContexts?: VisualContextInfo[]
	}
	response?: {
		content: string | null
		reasoning?: string
		toolCalls: ToolCall[]
		finishReason: FinishReason
		usage: Usage
	}
	toolCalls: TraceToolCall[]
	compression?: TraceCompression
	timing: { firstTokenAt?: number; firstReasoningAt?: number }
	rawRequest?: { text: string; truncated: boolean }
	rawResponse?: { text: string; truncated: boolean }
	error?: AgentErrorInfo
}

export interface TraceTurn {
	id: string
	index: number
	startedAt: number
	endedAt?: number
	userMessageId: string
	steps: TraceStep[]
	result?: TurnResult
}

export interface AgentTrace {
	turns: readonly TraceTurn[]
}

export interface AgentEventMap {
	change: AgentSnapshot
	stream: AgentStreamDelta
	activity: AgentActivity
	approval: ApprovalRequest | null
	toolcall: ToolCallEvent
	toolresult: ToolResultEvent
	modelchange: AgentModelInfo
	turnstart: TurnStartEvent
	turnend: TurnEndEvent
	llmrequest: LLMRequestEvent
	llmresponse: LLMResponseEvent
	/** 实际发生压缩后派发 */
	compression: CompressionEvent
	dispose: null
}

export type AgentEventType = keyof AgentEventMap
