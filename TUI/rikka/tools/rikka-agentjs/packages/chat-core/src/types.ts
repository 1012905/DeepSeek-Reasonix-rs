/**
 * 聊天 UI 的类型契约：会话快照、消息投影、设置草稿与本地提示
 */
import type {
	Agent,
	AgentActivity,
	AgentEnvironment,
	AgentErrorInfo,
	AgentModelInfo,
	ContextUsage,
	TurnResult,
	Usage,
} from '@rikka-agentjs/agent'

/** 输入框中的图片附件，`url` 为可直接发送的 data URL 或 http(s) 地址 */
export interface ChatAttachment {
	id: string
	name: string
	url: string
	mimeType: string
	size: number
}

/** 思考档位选项，`value` 为空串表示不下发思考字段 */
export interface ChatReasoningOption {
	value: string
	/** 缺省时由 UI 按内置档位表翻译 */
	label?: string
}

/** 模型设置草稿，与 `AgentModelInfo` 一一对应；密钥不在此结构中 */
export interface ChatSettings {
	baseURL: string
	model: string
	reasoning: string
	contextWindow: number
	maxTokens?: number
	temperature?: number
	tools: boolean
	streaming: boolean
	vision: boolean
	reasoningSupported: boolean
	namedToolChoice: boolean
	/** 把历史 assistant 消息的思考作为 reasoning_content 回传 */
	replayReasoning: boolean
}

/**
 * 设置面板提交的内容，`apiKey` 只在本次应用时读取，不写入快照
 *
 * `undefined` 表示沿用当前密钥，`null` 表示本次明确不使用密钥（不会回落到 `getApiKey`）
 */
export interface ChatSettingsInput extends Partial<ChatSettings> {
	apiKey?: string | null
}

/** 设置面板可读状态，附「是否已配置密钥」 */
export type ChatSettingsView = ChatSettings & { hasApiKey: boolean }

export type SettingsIssueCode =
	| 'baseURL-invalid'
	| 'model-required'
	| 'context-window-invalid'
	| 'max-tokens-invalid'
	| 'max-tokens-over-context'
	| 'temperature-invalid'

export interface SettingsIssue {
	field: keyof ChatSettings
	code: SettingsIssueCode
}

/** 工具调用的展示态；`pending` 表示结果尚未落库，执行中与中止后共用 */
export interface ChatToolCallView {
	id: string
	name: string
	arguments: string
	/** 单行参数摘要，超长截断 */
	preview: string
	status: 'pending' | 'done' | 'error'
	content?: string
}

export type ChatItem =
	| {
			kind: 'user'
			id: string
			text: string
			images: string[]
			createdAt: number
	  }
	| {
			kind: 'assistant'
			id: string
			text: string
			reasoning?: string
			/** 被中止或中途失败、未写完的回答 */
			interrupted: boolean
			streaming: boolean
			tools: ChatToolCallView[]
			createdAt: number
	  }
	| {
			kind: 'summary'
			id: string
			text: string
			createdAt: number
	  }

export interface ChatDraftView {
	text: string
	attachments: readonly ChatAttachment[]
}

export type ChatNotice =
	| { code: 'compress-empty' }
	| { code: 'invalid-settings'; field: keyof ChatSettings; reason: SettingsIssueCode }
	| { code: 'attachment-rejected'; reason: 'count' | 'type' | 'size'; detail?: string }
	| { code: 'attachment-failed'; detail: string }
	| { code: 'action-failed'; detail: string }

export interface ChatSnapshot {
	status: 'idle' | 'running'
	/** 运行中或本地动作进行中，用于禁用输入与设置 */
	busy: boolean
	items: readonly ChatItem[]
	/** 没有任何消息与流式草稿 */
	empty: boolean
	draft: ChatDraftView
	canSubmit: boolean
	canStop: boolean
	canRegenerate: boolean
	canCompress: boolean
	/** 有对话内容且空闲时可清空 */
	canClear: boolean
	canAttachImages: boolean
	activity: AgentActivity | null
	context: ContextUsage
	usage: Usage
	model: AgentModelInfo | null
	environment: AgentEnvironment
	error: AgentErrorInfo | null
	lastTurn: TurnResult | null
	settings: ChatSettingsView
	settingsDirty: boolean
	reasoningOptions: readonly ChatReasoningOption[]
	notice: ChatNotice | null
}

/** 与具体会话无关的运行环境只读源，供环境页使用 */
export interface ChatEnvironmentSource {
	getSnapshot: () => AgentEnvironment | null
	subscribe: (listener: (environment: AgentEnvironment | null) => void) => () => void
}

export interface ChatSessionOptions {
	agent: Agent
	/** 默认内置「默认 / 关闭 / 低 / 中 / 高」档位 */
	reasoningOptions?: readonly ChatReasoningOption[]
	/** 单条用户消息可带的图片数，默认 4 */
	maxAttachments?: number
	/** 单个附件字节上限，默认 8MB */
	maxAttachmentBytes?: number
	/** 读取附件，默认用 FileReader 转 data URL；需要上传对象存储时替换 */
	readAttachment?: (file: File) => Promise<ChatAttachment>
	/** 接管模型配置构建；提供后换接口地址、模型、能力位或密钥时都重建 LLM */
	buildLLM?: (settings: ChatSettings, apiKey?: string) => Parameters<Agent['setLLM']>[0]
	/** 重建 LLM 时未输入新密钥则取当前密钥 */
	getApiKey?: () => string | undefined
	/** 用户更换密钥后回调非空串，清除密钥后回调空串，供宿主持久化 */
	onApiKeyChange?: (apiKey: string) => void
}
