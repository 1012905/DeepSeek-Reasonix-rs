/**
 * 压缩提示词：把旧的完整轮次压成一段交接说明
 */
import type { Message } from '@rikka-agentjs/llms'

export const COMPRESSION_SYSTEM_PROMPT = `You compress earlier turns of an agent conversation into a compact context note.
Keep user goals, decisions, important facts, tool outcomes that still matter, open tasks, and constraints.
Drop greetings, repeated explanations, and raw tool payloads that no longer matter.
Write plain text without markdown headings, at most 200 words.`

export function buildSummaryMessages(messages: Message[]): Message[] {
	return [
		{ role: 'system', content: COMPRESSION_SYSTEM_PROMPT },
		...messages,
		{ role: 'user', content: 'Summarize the conversation above into a compact handoff note.' },
	]
}

export function formatSummary(summary: string): string {
	return `Earlier conversation summary:\n${summary}`
}
