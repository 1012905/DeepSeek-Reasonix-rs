/**
 * 系统提示词分层：基础 → 插件 → code SDK → 动态上下文
 */
import type { ComposedPrompt, PromptSegment } from '../types'

export const DEFAULT_SYSTEM_PROMPT = `You are an AI assistant embedded in a web application.
Use the available tools when they help complete the task, and never invent tool results.
Answer in the user's language and keep responses concise.`

export interface PromptSection {
	label: string
	text: string
}

export interface PromptParts {
	base: string
	plugins?: readonly PromptSection[]
	codeSdk?: string | null
	contexts?: readonly PromptSection[]
}

/** 组装提示词，同时保留分段来源；空段不进 text 也不进 segments */
export function composeSystemPrompt(parts: PromptParts): ComposedPrompt {
	const segments: PromptSegment[] = []

	const push = (source: PromptSegment['source'], label: string, text: string | null | undefined) => {
		const trimmed = text?.trim()
		if (trimmed) segments.push({ source, label, text: trimmed })
	}

	push('base', 'base', parts.base)
	for (const plugin of parts.plugins ?? []) push('plugin', plugin.label, plugin.text)
	if (parts.codeSdk) push('code-sdk', 'code-sdk', parts.codeSdk)
	for (const context of parts.contexts ?? []) push('context', context.label, context.text)

	const text = segments.map((segment) => segment.text).join('\n\n')
	const frozen = segments.map((segment) => Object.freeze(segment))
	return Object.freeze({ text, segments: Object.freeze(frozen) })
}
