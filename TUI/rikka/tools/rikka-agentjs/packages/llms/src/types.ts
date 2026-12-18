/**
 * LLM 传输层类型：只描述传输与协议，不涉及工具执行
 */

/** 工具调用参数保留原始 JSON 字符串，解析与校验由 Agent 完成 */
export interface ToolCall {
	id: string
	name: string
	arguments: string
}

export interface AssistantMessage {
	role: 'assistant'
	content: string | null
	toolCalls?: ToolCall[]
	reasoning?: string
}

/** 图片细节档位，映射到 wire 的 image_url.detail */
export type ImageDetail = 'auto' | 'low' | 'high'

export interface TextContentPart {
	type: 'text'
	text: string
}

/**
 * 图片内容
 *
 * `url` 支持 http(s) 与 data URL；`mimeType` 仅用于展示与估算，wire 不发送
 */
export interface ImageContentPart {
	type: 'image'
	url: string
	mimeType?: string
	detail?: ImageDetail
}

/** 文件内容，OpenAI 兼容 transport 暂不支持，发送时报 CONFIG_ERROR */
export interface FileContentPart {
	type: 'file'
	name: string
	url: string
	mimeType: string
}

export type ContentPart = TextContentPart | ImageContentPart | FileContentPart

/** 字符串等价于单个 text part，避免纯文本消息多一层数组 */
export type MessageContent = string | ContentPart[]

/** 传输层消息，映射到 OpenAI 兼容 wire 格式 */
export type Message =
	| { role: 'system'; content: string }
	| { role: 'user'; content: MessageContent }
	| AssistantMessage
	| { role: 'tool'; toolCallId: string; content: string }

/** 工具定义的中立投影，wire 适配在 client 内完成 */
export interface ToolSchema {
	name: string
	description: string
	parameters: Record<string, unknown>
}

export interface Usage {
	promptTokens: number
	completionTokens: number
	totalTokens: number
	cachedTokens?: number
	reasoningTokens?: number
}

export interface ModelCapabilities {
	tools: boolean
	streaming: boolean
	reasoning: boolean
	namedToolChoice: boolean
	contextWindow: number
	/** 是否接受图片输入 */
	vision: boolean
	/** 是否把历史 assistant 消息的 reasoning 作为 reasoning_content 回传，缺省 false */
	replayReasoning?: boolean
}

export interface RetryConfig {
	maxRetries?: number
	baseDelayMs?: number
	maxDelayMs?: number
	respectRetryAfter?: boolean
}

export interface LLMConfig {
	baseURL: string
	model: string
	apiKey?: string
	headers?: Record<string, string>
	customFetch?: typeof fetch
	transformRequestBody?: (body: Record<string, unknown>) => Record<string, unknown> | undefined
	transformResponse?: (data: unknown) => unknown
	/** 模型静默上限：连续无模型输出超过该时长即中止，默认 300000 */
	idleTimeoutMs?: number
	retry?: RetryConfig
	capabilities?: ModelCapabilities
	/**
	 * 思考档位，原样写入 `reasoning_effort`
	 *
	 * 非空：字段下发；`''` 或缺省：不下发任何思考字段
	 * 不校验取值，是否支持由模型端点决定
	 */
	reasoning?: string
}

/** 补全默认值后的配置，供 Agent 读取模型名与能力 */
export interface ResolvedLLMConfig {
	baseURL: string
	model: string
	apiKey: string
	headers: Record<string, string>
	fetch: typeof fetch
	transformRequestBody?: (body: Record<string, unknown>) => Record<string, unknown> | undefined
	transformResponse?: (data: unknown) => unknown
	idleTimeoutMs: number
	retry: Required<RetryConfig>
	capabilities?: ModelCapabilities
	reasoning?: string
}

export interface GenerationOptions {
	temperature?: number
	maxTokens?: number
	topP?: number
}

export type ToolChoice = 'auto' | 'none' | 'required' | { name: string }

export interface ChatRequest {
	messages: Message[]
	tools?: ToolSchema[]
	toolChoice?: ToolChoice
	generation?: GenerationOptions
	signal?: AbortSignal
	/** 流式请求保留原始 SSE 文本，随响应的 `rawResponse` 返回；非流式无需开启 */
	captureRaw?: boolean
}

export type FinishReason = 'stop' | 'tool_calls' | 'length' | 'content_filter'

export interface ChatResponse {
	message: AssistantMessage
	finishReason: FinishReason
	usage: Usage
	rawRequest?: unknown
	rawResponse?: unknown
}

export type StreamEvent =
	| { type: 'text-delta'; text: string }
	| { type: 'reasoning-delta'; text: string }
	| {
			type: 'tool-call-delta'
			index: number
			id?: string
			name?: string
			argumentsDelta: string
	  }
	| { type: 'usage'; usage: Usage }
	| { type: 'finish'; finishReason: FinishReason }

export interface StreamRequest extends ChatRequest {
	onEvent?: (event: StreamEvent) => void
}
