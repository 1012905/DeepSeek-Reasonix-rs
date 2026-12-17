/**
 * 上下文压缩：按完整轮次切分、估算 token、主模型摘要与失败回退
 */
import type { LLM, Message, MessageContent, Usage } from '@rikka-agentjs/llms'

import { buildSummaryMessages, formatSummary } from './prompt/compression'
import type { AgentMessage } from './types'
import { errorMessage, isAbortError, toLLMMessage, uid } from './utils'

export const DEFAULT_COMPRESSION_THRESHOLD = 0.8
export const DEFAULT_KEEP_RECENT_TURNS = 2

const MESSAGE_OVERHEAD_TOKENS = 4

/** 图片无法精确计数，按固定常量估算 */
export const DEFAULT_IMAGE_TOKENS = 1024

export type MessageRole = 'system' | 'user' | 'assistant' | 'tool'

/** 估算纯文本 token：ASCII 按 4 字符一个，非 ASCII 按 1 字符一个 */
export function estimateTextTokens(text: string): number {
	let ascii = 0
	let other = 0
	for (const char of text) {
		if (char.charCodeAt(0) < 128) ascii += 1
		else other += 1
	}
	return Math.ceil(ascii / 4) + other
}

function contentTokens(content: MessageContent): number {
	if (typeof content === 'string') return estimateTextTokens(content)
	let total = 0
	for (const part of content) {
		if (part.type === 'text') total += estimateTextTokens(part.text)
		else if (part.type === 'image') total += DEFAULT_IMAGE_TOKENS
		else total += estimateTextTokens(part.name)
	}
	return total
}

/** 单条消息的估算 token，含固定消息开销 */
export function estimateMessageTokens(message: AgentMessage): number {
	let total = MESSAGE_OVERHEAD_TOKENS
	if (message.role === 'assistant') {
		total += estimateTextTokens(message.content ?? '')
		if (message.reasoning) total += estimateTextTokens(message.reasoning)
		for (const call of message.toolCalls ?? []) {
			total += estimateTextTokens(call.name)
			total += estimateTextTokens(call.arguments)
		}
	} else {
		total += contentTokens(message.content)
	}
	return total
}

/** 粗略估算 token：逐条累加消息开销与内容 */
export function estimateTokens(messages: readonly AgentMessage[]): number {
	let total = 0
	for (const message of messages) total += estimateMessageTokens(message)
	return total
}

/** 按角色拆分估算，用于上下文占用面板 */
export function estimateTokensByRole(
	messages: readonly AgentMessage[]
): Record<MessageRole, number> {
	const totals: Record<MessageRole, number> = { system: 0, user: 0, assistant: 0, tool: 0 }
	for (const message of messages) totals[message.role] += estimateMessageTokens(message)
	return totals
}

/** 轮次数：以 user 消息为起点计数 */
export function countTurns(messages: readonly AgentMessage[]): number {
	let turns = 0
	for (const message of messages) {
		if (message.role === 'user') turns += 1
	}
	return turns
}

/**
 * 找出压缩边界：保留最近 `keepRecentTurns` 个完整轮次
 *
 * 轮次以 user 消息为起点，保证 assistant tool_calls 与其 tool 结果不被拆开
 */
export function findCompressionBoundary(
	messages: readonly AgentMessage[],
	keepRecentTurns: number
): number | undefined {
	const turnStarts: number[] = []
	messages.forEach((message, index) => {
		if (message.role === 'user') turnStarts.push(index)
	})
	if (turnStarts.length <= keepRecentTurns) return undefined
	return turnStarts[turnStarts.length - keepRecentTurns]
}

/** 是否还有可压缩的完整轮次：边界必须在历史中段，不能是空的前缀 */
export function canCompress(
	messages: readonly AgentMessage[],
	keepRecentTurns: number
): boolean {
	const boundary = findCompressionBoundary(messages, keepRecentTurns)
	return boundary !== undefined && boundary > 0
}

export interface CompressionOptions {
	llm: LLM
	contextWindow: number
	threshold?: number
	keepRecentTurns?: number
	/** 跳过阈值判断，用于手动压缩 */
	force?: boolean
	signal?: AbortSignal
}

/** 摘要请求不带图片，避免压缩依赖 vision 能力 */
function flattenContent(message: Message): Message {
	if (message.role !== 'user' || typeof message.content === 'string') return message
	const text = message.content
		.map((part) => {
			if (part.type === 'text') return part.text
			if (part.type === 'image') return '[image]'
			return `[file: ${part.name}]`
		})
		.join('\n')
	return { role: 'user', content: text }
}

export interface CompressionOutcome {
	messages: AgentMessage[]
	changed: boolean
	beforeTokens: number
	afterTokens: number
	droppedMessages: number
	/** 被摘要或丢弃的原文，不进入上下文，交给轨迹归档 */
	archived: AgentMessage[]
	/** 摘要正文，仅在摘要成功时存在 */
	summary?: string
	usage?: Usage
	warning?: string
}

function unchanged(messages: readonly AgentMessage[], beforeTokens: number): CompressionOutcome {
	return {
		messages: [...messages],
		changed: false,
		beforeTokens,
		afterTokens: beforeTokens,
		droppedMessages: 0,
		archived: [],
	}
}

export async function compressHistory(
	messages: readonly AgentMessage[],
	options: CompressionOptions
): Promise<CompressionOutcome> {
	const threshold = options.threshold ?? DEFAULT_COMPRESSION_THRESHOLD
	const keepRecentTurns = options.keepRecentTurns ?? DEFAULT_KEEP_RECENT_TURNS
	const limit = options.contextWindow * threshold
	const beforeTokens = estimateTokens(messages)

	if (!options.force && beforeTokens <= limit) return unchanged(messages, beforeTokens)

	const boundary = findCompressionBoundary(messages, keepRecentTurns)
	if (boundary === undefined || boundary <= 0) return unchanged(messages, beforeTokens)

	const oldMessages = messages.slice(0, boundary)
	const keptMessages = messages.slice(boundary)

	try {
		const response = await options.llm.chat({
			messages: buildSummaryMessages(oldMessages.map(toLLMMessage).map(flattenContent)),
			...(options.signal ? { signal: options.signal } : {}),
		})
		const summary = response.message.content?.trim()
		if (!summary) throw new Error('Summary response was empty')
		const summaryMessage: AgentMessage = {
			id: uid('msg'),
			role: 'system',
			content: formatSummary(summary),
			source: 'compression',
			createdAt: Date.now(),
		}
		const next = [summaryMessage, ...keptMessages]
		return {
			messages: next,
			changed: true,
			beforeTokens,
			afterTokens: estimateTokens(next),
			droppedMessages: messages.length - next.length,
			archived: oldMessages,
			summary,
			usage: response.usage,
		}
	} catch (error) {
		if (isAbortError(error)) throw error
		const fallback = dropOldest(messages, keepRecentTurns, limit)
		const dropped = messages.length - fallback.length
		return {
			messages: fallback,
			changed: dropped > 0,
			beforeTokens,
			afterTokens: estimateTokens(fallback),
			droppedMessages: dropped,
			archived: dropped > 0 ? messages.slice(0, dropped) : [],
			warning:
				dropped > 0
					? `History compression failed: ${errorMessage(error)}; dropped older turns`
					: `History compression failed: ${errorMessage(error)}; no older turns to drop`,
		}
	}
}

/** 摘要失败时退化为丢弃最旧完整轮次，直到回到阈值内 */
function dropOldest(
	messages: readonly AgentMessage[],
	keepRecentTurns: number,
	limit: number
): AgentMessage[] {
	let next = [...messages]
	while (estimateTokens(next) > limit) {
		const boundary = findCompressionBoundary(next, keepRecentTurns)
		if (boundary === undefined || boundary <= 0) break
		next = next.slice(boundary)
	}
	return next
}
