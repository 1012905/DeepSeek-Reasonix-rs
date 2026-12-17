/**
 * 把 Agent 消息投影成渲染项：配对工具结果、合并流式草稿、跳过已归档系统消息
 */
import type { AgentMessage, AgentSnapshot, MessageContent } from '@rikka-agentjs/agent'

import type { ChatItem, ChatToolCallView } from './types'

const PREVIEW_LIMIT = 120

/** 取消息中的纯文本部分，图片与文件不参与 */
export function messageText(content: MessageContent): string {
	if (typeof content === 'string') return content
	const chunks: string[] = []
	for (const part of content) {
		if (part.type === 'text') chunks.push(part.text)
	}
	return chunks.join('\n')
}

/** 取消息中的图片地址，按出现顺序 */
export function messageImages(content: MessageContent): string[] {
	if (typeof content === 'string') return []
	const urls: string[] = []
	for (const part of content) {
		if (part.type === 'image') urls.push(part.url)
	}
	return urls
}

/** 参数压成单行摘要，非法 JSON 原样截断 */
export function previewArguments(raw: string): string {
	let text = raw.trim()
	try {
		text = JSON.stringify(JSON.parse(text))
	} catch {
		text = text.replace(/\s+/g, ' ')
	}
	return text.length > PREVIEW_LIMIT ? `${text.slice(0, PREVIEW_LIMIT)}…` : text
}

interface ToolResult {
	content: string
	isError: boolean
}

function collectResults(messages: readonly AgentMessage[]): Map<string, ToolResult> {
	const results = new Map<string, ToolResult>()
	for (const message of messages) {
		if (message.role === 'tool') {
			results.set(message.toolCallId, {
				content: message.content,
				isError: message.isError === true,
			})
		}
	}
	return results
}

function toToolView(
	call: { id: string; name: string; arguments: string },
	results: Map<string, ToolResult>
): ChatToolCallView {
	const result = results.get(call.id)
	return {
		id: call.id,
		name: call.name,
		arguments: call.arguments,
		preview: previewArguments(call.arguments),
		status: result ? (result.isError ? 'error' : 'done') : 'pending',
		...(result ? { content: result.content } : {}),
	}
}

/**
 * 生成渲染项
 *
 * 流式草稿单独追加在末尾，其 id 与最终 assistant 消息一致，React 键保持稳定
 */
export function projectItems(
	messages: readonly AgentMessage[],
	streaming: AgentSnapshot['streaming']
): ChatItem[] {
	return applyStreaming(projectBaseItems(messages), messages, streaming)
}

/** 已提交消息的投影；流式草稿单独追加，便于宿主按消息变化缓存 */
export function projectBaseItems(messages: readonly AgentMessage[]): ChatItem[] {
	const results = collectResults(messages)
	const items: ChatItem[] = []

	for (const message of messages) {
		switch (message.role) {
			case 'system':
				if (message.source === 'compression') {
					items.push({
						kind: 'summary',
						id: message.id,
						text: message.content,
						createdAt: message.createdAt,
					})
				}
				break
			case 'user':
				items.push({
					kind: 'user',
					id: message.id,
					text: messageText(message.content),
					images: messageImages(message.content),
					createdAt: message.createdAt,
				})
				break
			case 'assistant':
				items.push({
					kind: 'assistant',
					id: message.id,
					text: message.content ?? '',
					...(message.reasoning ? { reasoning: message.reasoning } : {}),
					interrupted: message.interrupted === true,
					streaming: false,
					tools: (message.toolCalls ?? []).map((call) => toToolView(call, results)),
					createdAt: message.createdAt,
				})
				break
			case 'tool':
				break
		}
	}

	return items
}

/** 把流式草稿追加到已提交投影末尾；同 id 的消息已落库时以消息为准 */
export function applyStreaming(
	items: ChatItem[],
	messages: readonly AgentMessage[],
	streaming: AgentSnapshot['streaming']
): ChatItem[] {
	if (!streaming) return items
	if (messages.some((message) => message.id === streaming.messageId)) return items
	return [
		...items,
		{
			kind: 'assistant',
			id: streaming.messageId,
			text: streaming.text,
			...(streaming.reasoning ? { reasoning: streaming.reasoning } : {}),
			interrupted: false,
			streaming: true,
			tools: [],
			createdAt: 0,
		},
	]
}
