/**
 * Agent 内部小工具：id、错误归一、消息转换与用量累加
 */
import { LLMError, LLMErrorCode, type Message, type Usage } from '@rikka-agentjs/llms'

import { AgentError } from './errors'
import type { AgentErrorInfo, AgentMessage } from './types'

let sequence = 0

export function uid(prefix: string): string {
	sequence += 1
	return `${prefix}_${Date.now().toString(36)}_${sequence.toString(36)}`
}

export function errorMessage(error: unknown): string {
	if (error instanceof Error) return error.message || error.name
	return String(error)
}

export function abortError(): Error {
	const error = new Error('Request aborted')
	error.name = 'AbortError'
	return error
}

export function isAbortError(error: unknown): boolean {
	if (error instanceof LLMError) return error.code === LLMErrorCode.ABORTED
	return error instanceof Error && error.name === 'AbortError'
}

export function suppress(run: () => void): void {
	try {
		run()
	} catch {
		// 宿主回调异常不打断 Agent 状态推进
	}
}

/** 归一失败原因，保留传输层分类供 UI 决策 */
export function toAgentErrorInfo(error: unknown): AgentErrorInfo {
	if (error instanceof LLMError) {
		return {
			code: error.code,
			message: error.message,
			retryable: error.retryable,
			...(error.status !== undefined ? { status: error.status } : {}),
		}
	}
	if (error instanceof AgentError) {
		return { code: 'AGENT_ERROR', message: error.message, retryable: false }
	}
	return { code: 'UNKNOWN', message: errorMessage(error), retryable: false }
}

/** 解析工具参数的展示形态，失败时保留原始字符串 */
export function previewArguments(raw: string): unknown {
	if (raw.trim() === '') return {}
	try {
		return JSON.parse(raw)
	} catch {
		return raw
	}
}

/** AgentMessage 转传输层消息，去掉 id、createdAt 与错误标记 */
export function toLLMMessage(message: AgentMessage): Message {
	switch (message.role) {
		case 'system':
			return { role: 'system', content: message.content }
		case 'user':
			return { role: 'user', content: message.content }
		case 'assistant':
			return {
				role: 'assistant',
				content: message.content,
				...(message.toolCalls ? { toolCalls: message.toolCalls } : {}),
				...(message.reasoning ? { reasoning: message.reasoning } : {}),
			}
		case 'tool':
			return { role: 'tool', toolCallId: message.toolCallId, content: message.content }
	}
}

export function emptyUsage(): Usage {
	return { promptTokens: 0, completionTokens: 0, totalTokens: 0 }
}

export function mergeUsage(total: Usage, delta: Usage): Usage {
	const cachedTokens = (total.cachedTokens ?? 0) + (delta.cachedTokens ?? 0)
	const reasoningTokens = (total.reasoningTokens ?? 0) + (delta.reasoningTokens ?? 0)
	return {
		promptTokens: total.promptTokens + delta.promptTokens,
		completionTokens: total.completionTokens + delta.completionTokens,
		totalTokens: total.totalTokens + delta.totalTokens,
		...(cachedTokens > 0 ? { cachedTokens } : {}),
		...(reasoningTokens > 0 ? { reasoningTokens } : {}),
	}
}
