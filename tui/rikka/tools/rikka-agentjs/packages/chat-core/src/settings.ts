/**
 * 设置草稿与 Agent 配置之间的映射、校验与比较
 */
import type {
	AgentModelInfo,
	GenerationOptions,
	LLMConfig,
	ModelCapabilities,
} from '@rikka-agentjs/agent'

import type {
	ChatReasoningOption,
	ChatSettings,
	ChatSettingsView,
	SettingsIssue,
} from './types'

export const DEFAULT_CONTEXT_WINDOW = 128_000

export const DEFAULT_REASONING_OPTIONS: readonly ChatReasoningOption[] = [
	{ value: '' },
	{ value: 'none' },
	{ value: 'low' },
	{ value: 'medium' },
	{ value: 'high' },
]

function optionalNumber(value: number | undefined): number | undefined {
	return typeof value === 'number' && Number.isFinite(value) ? value : undefined
}

/** 按当前模型构造设置草稿；模型缺失时给可编辑的默认值 */
export function settingsFromModel(model: AgentModelInfo | null): ChatSettings {
	const capabilities = model?.capabilities
	const maxTokens = optionalNumber(model?.generation?.maxTokens)
	const temperature = optionalNumber(model?.generation?.temperature)
	return {
		baseURL: model?.baseURL ?? '',
		model: model?.model ?? '',
		reasoning: model?.reasoning ?? '',
		contextWindow: capabilities?.contextWindow ?? DEFAULT_CONTEXT_WINDOW,
		...(maxTokens !== undefined ? { maxTokens } : {}),
		...(temperature !== undefined ? { temperature } : {}),
		tools: capabilities?.tools ?? true,
		streaming: capabilities?.streaming ?? true,
		vision: capabilities?.vision ?? false,
		reasoningSupported: capabilities?.reasoning ?? false,
		namedToolChoice: capabilities?.namedToolChoice ?? true,
		replayReasoning: capabilities?.replayReasoning ?? false,
	}
}

export function settingsView(
	settings: ChatSettings,
	model: AgentModelInfo | null
): ChatSettingsView {
	return { ...settings, hasApiKey: model?.hasApiKey === true }
}

function isHttpURL(value: string): boolean {
	try {
		const url = new URL(value)
		return url.protocol === 'http:' || url.protocol === 'https:'
	} catch {
		return false
	}
}

function isPositiveInteger(value: number | undefined): boolean {
	return value === undefined || (Number.isInteger(value) && value > 0)
}

/** 返回第一个校验问题，全部合法时为 null */
export function validateSettings(settings: ChatSettings): SettingsIssue | null {
	if (!isHttpURL(settings.baseURL.trim())) {
		return { field: 'baseURL', code: 'baseURL-invalid' }
	}
	if (settings.model.trim() === '') {
		return { field: 'model', code: 'model-required' }
	}
	if (!isPositiveInteger(settings.contextWindow)) {
		return { field: 'contextWindow', code: 'context-window-invalid' }
	}
	if (!isPositiveInteger(settings.maxTokens)) {
		return { field: 'maxTokens', code: 'max-tokens-invalid' }
	}
	if (settings.maxTokens !== undefined && settings.maxTokens > settings.contextWindow) {
		return { field: 'maxTokens', code: 'max-tokens-over-context' }
	}
	if (
		settings.temperature !== undefined &&
		(!Number.isFinite(settings.temperature) ||
			settings.temperature < 0 ||
			settings.temperature > 2)
	) {
		return { field: 'temperature', code: 'temperature-invalid' }
	}
	return null
}

export function settingsToCapabilities(settings: ChatSettings): ModelCapabilities {
	return {
		tools: settings.tools,
		streaming: settings.streaming,
		reasoning: settings.reasoningSupported,
		namedToolChoice: settings.namedToolChoice,
		contextWindow: settings.contextWindow,
		vision: settings.vision,
		replayReasoning: settings.replayReasoning,
	}
}

/** 默认的模型配置构建；宿主自定义 transport 时改用 `buildLLM` */
export function settingsToLLM(settings: ChatSettings, apiKey?: string): LLMConfig {
	const reasoning = settings.reasoning.trim()
	return {
		baseURL: settings.baseURL.trim(),
		model: settings.model.trim(),
		...(apiKey ? { apiKey } : {}),
		...(reasoning ? { reasoning } : {}),
		capabilities: settingsToCapabilities(settings),
	}
}

export function settingsToGeneration(
	settings: ChatSettings,
	base?: GenerationOptions
): GenerationOptions | undefined {
	const generation: GenerationOptions = { ...base }
	if (settings.maxTokens === undefined) delete generation.maxTokens
	else generation.maxTokens = settings.maxTokens
	if (settings.temperature === undefined) delete generation.temperature
	else generation.temperature = settings.temperature
	return Object.keys(generation).length > 0 ? generation : undefined
}

export function sameCapabilities(a: ModelCapabilities, b: ModelCapabilities): boolean {
	return (
		a.tools === b.tools &&
		a.streaming === b.streaming &&
		a.reasoning === b.reasoning &&
		a.namedToolChoice === b.namedToolChoice &&
		a.contextWindow === b.contextWindow &&
		a.vision === b.vision &&
		(a.replayReasoning ?? false) === (b.replayReasoning ?? false)
	)
}

/** 与 LLM 的地址归一规则保持一致：去首尾空白与尾部斜杠 */
export function normalizeBaseURL(value: string): string {
	return value.trim().replace(/\/+$/, '')
}

/** 只有这些字段变化才需要重建 LLM，其余走原地更新 */
export function transportChanged(settings: ChatSettings, model: AgentModelInfo | null): boolean {
	if (!model) return true
	return (
		normalizeBaseURL(settings.baseURL) !== model.baseURL ||
		settings.model.trim() !== model.model ||
		!sameCapabilities(settingsToCapabilities(settings), model.capabilities)
	)
}
