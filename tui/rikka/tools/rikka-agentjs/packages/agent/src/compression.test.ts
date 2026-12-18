import { describe, expect, it } from 'vitest'

import {
	canCompress,
	compressHistory,
	countTurns,
	DEFAULT_IMAGE_TOKENS,
	estimateTextTokens,
	estimateTokens,
	estimateTokensByRole,
	findCompressionBoundary,
} from './compression'
import type { AgentMessage } from './types'
import { createTestLLM } from './testing/mock'

function turn(index: number, text = 'x'.repeat(80)): AgentMessage[] {
	return [
		{ id: `u${index}`, role: 'user', content: text, createdAt: index * 2 },
		{ id: `a${index}`, role: 'assistant', content: text, createdAt: index * 2 + 1 },
	]
}

function history(turns: number, text?: string): AgentMessage[] {
	return Array.from({ length: turns }, (_, index) => turn(index, text)).flat()
}

describe('estimateTokens', () => {
	it('returns zero for an empty history', () => {
		expect(estimateTokens([])).toBe(0)
	})

	it('counts ASCII by four characters and CJK by one', () => {
		const messages: AgentMessage[] = [
			{ id: 'u1', role: 'user', content: 'abcd', createdAt: 1 },
			{ id: 'u2', role: 'user', content: '中文', createdAt: 2 },
		]
		expect(estimateTokens(messages)).toBe(5 + 6)
	})

	it('includes assistant tool call names and arguments', () => {
		const messages: AgentMessage[] = [
			{
				id: 'a1',
				role: 'assistant',
				content: null,
				toolCalls: [{ id: 'c1', name: 'abcd', arguments: '{"x":1}' }],
				createdAt: 1,
			},
		]
		expect(estimateTokens(messages)).toBe(7)
	})

	it('counts image parts with a fixed estimate', () => {
		const messages: AgentMessage[] = [
			{
				id: 'u1',
				role: 'user',
				content: [
					{ type: 'text', text: 'abcd' },
					{ type: 'image', url: 'https://example.com/a.png' },
				],
				createdAt: 1,
			},
		]
		expect(estimateTokens(messages)).toBe(4 + 1 + DEFAULT_IMAGE_TOKENS)
	})
})

describe('findCompressionBoundary', () => {
	it('keeps the requested number of recent turns', () => {
		const messages = history(3)
		expect(findCompressionBoundary(messages, 2)).toBe(2)
		expect(findCompressionBoundary(messages, 1)).toBe(4)
	})

	it('returns undefined when there are not enough turns', () => {
		expect(findCompressionBoundary(history(2), 2)).toBeUndefined()
	})
})

describe('compressHistory', () => {
	const signal = new AbortController().signal

	it('does nothing when under the threshold', async () => {
		const { llm, fetchMock } = createTestLLM([])
		const messages = history(1)
		const outcome = await compressHistory(messages, {
			llm,
			contextWindow: 8192,
			keepRecentTurns: 1,
			signal,
		})
		expect(outcome.changed).toBe(false)
		expect(outcome.messages).toEqual(messages)
		expect(fetchMock).not.toHaveBeenCalled()
	})

	it('replaces older turns with a system summary', async () => {
		const { llm, bodies } = createTestLLM([{ content: 'summary text' }])
		const messages = history(3)
		const outcome = await compressHistory(messages, {
			llm,
			contextWindow: 100,
			threshold: 0.5,
			keepRecentTurns: 1,
			signal,
		})

		expect(outcome.changed).toBe(true)
		expect(outcome.usage?.totalTokens).toBe(2)
		expect(outcome.messages[0]).toMatchObject({ role: 'system', source: 'compression' })
		expect(outcome.messages[0].content).toContain('summary text')
		expect(outcome.messages.slice(1)).toEqual(messages.slice(4))
		expect(bodies[0].messages).toHaveLength(6)
		expect(bodies[0].messages[0].role).toBe('system')
		expect(bodies[0].messages.at(-1)?.role).toBe('user')
	})

	it('flattens image parts in the summary request', async () => {
		const { llm, bodies } = createTestLLM([{ content: 'summary text' }])
		const messages: AgentMessage[] = [
			{
				id: 'u0',
				role: 'user',
				content: [
					{ type: 'text', text: 'what is this' },
					{ type: 'image', url: 'https://example.com/a.png' },
				],
				createdAt: 1,
			},
			{ id: 'a0', role: 'assistant', content: 'x'.repeat(80), createdAt: 2 },
			...history(3),
		]

		const outcome = await compressHistory(messages, {
			llm,
			contextWindow: 100,
			threshold: 0.5,
			keepRecentTurns: 1,
			signal,
		})

		expect(outcome.changed).toBe(true)
		expect(bodies[0].messages).toContainEqual({
			role: 'user',
			content: 'what is this\n[image]',
		})
	})

	it('keeps assistant tool calls and their tool results together', async () => {
		const { llm } = createTestLLM([{ content: 'summary text' }])
		const messages: AgentMessage[] = [
			...history(2),
			{ id: 'u2', role: 'user', content: 'go', createdAt: 10 },
			{
				id: 'a2',
				role: 'assistant',
				content: null,
				toolCalls: [{ id: 'call_2', name: 'echo', arguments: '{}' }],
				createdAt: 11,
			},
			{ id: 't2', role: 'tool', toolCallId: 'call_2', content: 'ok', createdAt: 12 },
		]

		const outcome = await compressHistory(messages, {
			llm,
			contextWindow: 100,
			threshold: 0.5,
			keepRecentTurns: 2,
			signal,
		})

		expect(outcome.messages.some((message) => message.id === 'a2')).toBe(true)
		expect(outcome.messages.some((message) => message.id === 't2')).toBe(true)
		expect(outcome.messages.filter((message) => message.role === 'user').at(-1)?.id).toBe('u2')
	})

	it('falls back to dropping older turns when summarization fails', async () => {
		const { llm } = createTestLLM([{ status: 500, error: 'boom' }])
		const messages = history(4)
		const outcome = await compressHistory(messages, {
			llm,
			contextWindow: 100,
			threshold: 0.5,
			keepRecentTurns: 1,
			signal,
		})

		expect(outcome.changed).toBe(true)
		expect(outcome.warning).toContain('History compression failed')
		expect(outcome.messages).toEqual(messages.slice(6))
	})

	it('propagates aborts instead of falling back', async () => {
		const { llm, fetchMock } = createTestLLM([])
		const controller = new AbortController()
		controller.abort()

		await expect(
			compressHistory(history(3), {
				llm,
				contextWindow: 100,
				threshold: 0.5,
				keepRecentTurns: 1,
				signal: controller.signal,
			})
		).rejects.toMatchObject({ code: 'ABORTED' })
		expect(fetchMock).not.toHaveBeenCalled()
	})
})

describe('compressHistory force', () => {
	const signal = new AbortController().signal

	it('compresses below the threshold and reports archived and token counts', async () => {
		const { llm, fetchMock } = createTestLLM([{ content: 'summary text' }])
		const messages = history(3)

		const outcome = await compressHistory(messages, {
			llm,
			contextWindow: 8192,
			keepRecentTurns: 1,
			force: true,
			signal,
		})

		expect(fetchMock).toHaveBeenCalledTimes(1)
		expect(outcome.changed).toBe(true)
		expect(outcome.summary).toBe('summary text')
		expect(outcome.archived).toEqual(messages.slice(0, 4))
		expect(outcome.beforeTokens).toBe(estimateTokens(messages))
		expect(outcome.afterTokens).toBe(estimateTokens(outcome.messages))
		expect(outcome.afterTokens).toBeLessThan(outcome.beforeTokens)
		expect(outcome.droppedMessages).toBe(messages.length - outcome.messages.length)
		expect(outcome.messages.slice(1)).toEqual(messages.slice(4))
	})

	it('returns unchanged when there is no compressible turn', async () => {
		const { llm, fetchMock } = createTestLLM([])
		const messages = history(2)

		const outcome = await compressHistory(messages, {
			llm,
			contextWindow: 8192,
			keepRecentTurns: 2,
			force: true,
			signal,
		})

		expect(fetchMock).not.toHaveBeenCalled()
		expect(outcome).toMatchObject({
			changed: false,
			droppedMessages: 0,
			archived: [],
			beforeTokens: estimateTokens(messages),
			afterTokens: estimateTokens(messages),
		})
	})

	it('does not claim a change when the fallback drops nothing', async () => {
		const { llm } = createTestLLM([{ status: 500, error: 'boom' }])
		const messages = history(3)

		const outcome = await compressHistory(messages, {
			llm,
			contextWindow: 8192,
			keepRecentTurns: 1,
			force: true,
			signal,
		})

		expect(outcome.changed).toBe(false)
		expect(outcome.archived).toEqual([])
		expect(outcome.messages).toEqual(messages)
		expect(outcome.warning).toContain('History compression failed')
		expect(outcome.warning).toContain('no older turns to drop')
	})
})

describe('role estimates', () => {
	it('splits tokens by role and sums to the total', () => {
		const messages: AgentMessage[] = [
			{ id: 's1', role: 'system', content: 'abcd', createdAt: 1 },
			{ id: 'u1', role: 'user', content: 'abcd', createdAt: 2 },
			{ id: 'a1', role: 'assistant', content: 'abcd', createdAt: 3 },
			{ id: 't1', role: 'tool', toolCallId: 'c1', content: 'abcd', createdAt: 4 },
		]

		const byRole = estimateTokensByRole(messages)

		expect(byRole).toEqual({ system: 5, user: 5, assistant: 5, tool: 5 })
		expect(Object.values(byRole).reduce((sum, value) => sum + value, 0)).toBe(
			estimateTokens(messages)
		)
		expect(estimateTextTokens('abcd')).toBe(1)
	})

	it('counts turns and compressibility from user messages', () => {
		expect(countTurns(history(3))).toBe(3)
		expect(countTurns([])).toBe(0)
		expect(canCompress(history(1), 2)).toBe(false)
		expect(canCompress(history(3), 2)).toBe(true)
		expect(canCompress(history(2), 2)).toBe(false)
	})
})
