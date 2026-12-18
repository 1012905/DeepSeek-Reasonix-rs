import { LLM } from '@rikka-agentjs/llms'
import { afterEach, describe, expect, it, vi } from 'vitest'

import { Agent } from './Agent'
import { estimateTextTokens, estimateTokens } from './compression'
import { AgentBusyError, AgentError } from './errors'
import {
	DEFAULT_CAPABILITIES,
	createTestLLM,
	type FakeReply,
} from './testing/mock'
import type { AgentConfig, AgentMessage, CompressionEvent } from './types'

function history(turns: number, text = 'x'.repeat(80)): AgentMessage[] {
	return Array.from({ length: turns }, (_, index) => [
		{ id: `u${index}`, role: 'user' as const, content: text, createdAt: index * 2 },
		{ id: `a${index}`, role: 'assistant' as const, content: text, createdAt: index * 2 + 1 },
	]).flat()
}

function makeAgent(replies: FakeReply[], config: Partial<AgentConfig> = {}) {
	const test = createTestLLM(replies)
	const agent = new Agent({ llm: test.llm, stream: false, ...config })
	return { ...test, agent }
}

function hangingLLM(): LLM {
	const fetchMock = vi.fn<typeof fetch>((_url, init) => {
		return new Promise<Response>((_resolve, reject) => {
			init?.signal?.addEventListener('abort', () => {
				const error = new Error('aborted')
				error.name = 'AbortError'
				reject(error)
			})
		})
	})
	return new LLM({
		baseURL: 'http://test.local/v1',
		model: 'test-model',
		customFetch: fetchMock,
		capabilities: { ...DEFAULT_CAPABILITIES },
		retry: { maxRetries: 0, baseDelayMs: 1, maxDelayMs: 2 },
	})
}

afterEach(() => {
	vi.restoreAllMocks()
})

describe('snapshot.context', () => {
	it('reports message tokens before the first prompt is built', () => {
		const { agent } = makeAgent([], { initialMessages: history(3) })

		const { context } = agent.snapshot

		expect(context.estimatedTokens).toBe(estimateTokens(history(3)))
		expect(context.byRole).toEqual({ system: 0, user: 72, assistant: 72, tool: 0 })
		expect(context.turns).toBe(3)
		expect(context.compressible).toBe(true)
		expect(context.threshold).toBe(0.8)
		expect(context.contextWindow).toBe(DEFAULT_CAPABILITIES.contextWindow)
		expect(context.ratio).toBe(context.estimatedTokens / context.contextWindow)
	})

	it('adds the composed system prompt after a step', async () => {
		const { agent, bodies } = makeAgent([{ content: 'ok' }], {
			initialMessages: history(1),
			systemPrompt: 'y'.repeat(200),
		})

		await agent.send('go')

		const prompt = bodies[0].messages[0].content as string
		const promptTokens = estimateTextTokens(prompt)
		expect(promptTokens).toBeGreaterThan(0)
		expect(agent.snapshot.context.byRole.system).toBe(promptTokens)
		expect(agent.snapshot.context.estimatedTokens).toBe(
			promptTokens + estimateTokens(agent.snapshot.messages)
		)
	})

	it('recomputes the ratio when the context window changes', () => {
		const { agent } = makeAgent([], { initialMessages: history(3) })
		const before = agent.snapshot.context
		const smaller = createTestLLM([], {
			capabilities: { ...DEFAULT_CAPABILITIES, contextWindow: 200 },
		})

		agent.setLLM(smaller.llm)

		const after = agent.snapshot.context
		expect(after.contextWindow).toBe(200)
		expect(after.estimatedTokens).toBe(before.estimatedTokens)
		expect(after.ratio).toBeCloseTo(before.estimatedTokens / 200)
	})
})

describe('compress', () => {
	it('is a no-op under the threshold unless forced', async () => {
		const { agent, fetchMock } = makeAgent([], { initialMessages: history(3) })
		const events: CompressionEvent[] = []
		agent.on('compression', (event) => events.push(event))

		const result = await agent.compress()

		expect(result).toMatchObject({ changed: false, droppedMessages: 0, archived: [] })
		expect(fetchMock).not.toHaveBeenCalled()
		expect(events).toEqual([])
		expect(agent.snapshot.messages).toHaveLength(6)
		expect(agent.snapshot.activity).toBeNull()
	})

	it('summarizes below the threshold when forced and archives the originals', async () => {
		const { agent } = makeAgent([{ content: 'summary text' }], {
			initialMessages: history(3),
			compression: { keepRecentTurns: 2 },
		})
		const events: CompressionEvent[] = []
		agent.on('compression', (event) => events.push(event))
		const before = agent.snapshot.context.estimatedTokens

		const result = await agent.compress({ force: true })

		expect(result).toMatchObject({
			changed: true,
			summary: 'summary text',
			droppedMessages: 1,
		})
		expect(result.archived).toEqual(history(3).slice(0, 2))
		expect(result.afterTokens).toBeLessThan(result.beforeTokens)
		expect(events).toEqual([
			{
				beforeTokens: result.beforeTokens,
				afterTokens: result.afterTokens,
				archivedCount: 2,
				usage: { promptTokens: 1, completionTokens: 1, totalTokens: 2 },
			},
		])
		expect(agent.snapshot.messages).toHaveLength(5)
		expect(agent.snapshot.messages[0]).toMatchObject({ role: 'system', source: 'compression' })
		expect(agent.snapshot.context.turns).toBe(2)
		expect(agent.snapshot.context.estimatedTokens).toBeLessThan(before)
		expect(agent.snapshot.usage.totalTokens).toBe(2)
		expect(agent.snapshot.activity).toBeNull()
	})

	it('honours a per-call keepRecentTurns override', async () => {
		const { agent } = makeAgent([{ content: 'summary text' }], {
			initialMessages: history(4),
		})

		const result = await agent.compress({ force: true, keepRecentTurns: 1 })

		expect(result.changed).toBe(true)
		expect(agent.snapshot.context.turns).toBe(1)
	})

	it('uses total occupancy when deciding a manual compression', async () => {
		const test = createTestLLM([{ content: 'ok' }, { content: 'summary text' }], {
			capabilities: { ...DEFAULT_CAPABILITIES, contextWindow: 1000 },
		})
		const agent = new Agent({
			llm: test.llm,
			stream: false,
			systemPrompt: 'x'.repeat(180),
			initialMessages: history(1),
			compression: { threshold: 0.1, keepRecentTurns: 1 },
		})

		await agent.send('go')
		expect(agent.snapshot.context.ratio).toBeGreaterThan(0.1)
		expect(estimateTokens(agent.snapshot.messages)).toBeLessThanOrEqual(100)

		const result = await agent.compress()

		expect(result.changed).toBe(true)
		expect(agent.snapshot.messages[0]).toMatchObject({ source: 'compression' })
		expect(agent.snapshot.activity).toBeNull()
	})

	it('blocks other history mutations while compressing', async () => {
		const { agent } = makeAgent([{ content: 'summary text' }], {
			initialMessages: history(3),
		})

		const pending = agent.compress({ force: true })
		const send = agent.send('hi')
		const second = agent.compress({ force: true })
		const sendCheck = expect(send).rejects.toBeInstanceOf(AgentBusyError)
		const secondCheck = expect(second).rejects.toBeInstanceOf(AgentBusyError)

		expect(() => agent.replaceMessages([])).toThrow(AgentBusyError)

		await sendCheck
		await secondCheck
		await expect(pending).resolves.toMatchObject({ changed: true })
		expect(agent.snapshot.messages).toHaveLength(5)
	})

	it('rejects an invalid per-call keepRecentTurns override', async () => {
		const { agent } = makeAgent([], { initialMessages: history(3) })

		await expect(agent.compress({ force: true, keepRecentTurns: 0 })).rejects.toThrow(
			AgentError
		)
		await expect(agent.compress({ force: true, keepRecentTurns: 1.5 })).rejects.toThrow(
			AgentError
		)
		expect(agent.snapshot.messages).toHaveLength(6)
		expect(agent.snapshot.activity).toBeNull()
	})

	it('rejects while a turn is running', async () => {
		const agent = new Agent({
			llm: hangingLLM(),
			stream: false,
			initialMessages: history(3),
		})

		const turn = agent.send('hi')
		await expect(agent.compress({ force: true })).rejects.toBeInstanceOf(AgentBusyError)
		agent.stop()
		await turn
	})
})

describe('automatic compression', () => {
	it('counts the system prompt when deciding to compress', async () => {
		const test = createTestLLM([{ content: 'summary text' }, { content: 'reply' }], {
			capabilities: { ...DEFAULT_CAPABILITIES, contextWindow: 300 },
		})
		const agent = new Agent({
			llm: test.llm,
			stream: false,
			systemPrompt: 'x'.repeat(400),
			initialMessages: history(3),
			compression: { threshold: 0.5, keepRecentTurns: 2 },
		})

		const events: CompressionEvent[] = []
		agent.on('compression', (event) => events.push(event))
		expect(agent.snapshot.context.estimatedTokens).toBeLessThanOrEqual(150)
		const result = await agent.send('go')

		expect(result).toMatchObject({ stopReason: 'completed', message: 'reply' })
		expect(test.bodies).toHaveLength(2)
		expect(test.bodies[0].tools).toBeUndefined()
		expect(agent.snapshot.messages[0]).toMatchObject({ source: 'compression' })
		expect(agent.snapshot.context.byRole.system).toBeGreaterThan(100)
		expect(events).toHaveLength(1)
		expect(events[0].turnId).toBeDefined()
		expect(events[0].archivedCount).toBe(4)
	})
})

describe('setCompression', () => {
	it('updates the threshold and keeps the snapshot in sync', () => {
		const { agent } = makeAgent([], { initialMessages: history(2) })
		expect(agent.snapshot.context.compressible).toBe(false)

		agent.setCompression({ threshold: 0.5, keepRecentTurns: 1 })

		expect(agent.snapshot.context.threshold).toBe(0.5)
		expect(agent.snapshot.context.compressible).toBe(true)
	})

	it('validates values and keeps the previous config', () => {
		const { agent } = makeAgent([])

		expect(() => agent.setCompression({ threshold: 0 })).toThrow(AgentError)
		expect(() => agent.setCompression({ threshold: 1.2 })).toThrow(AgentError)
		expect(() => agent.setCompression({ keepRecentTurns: 0 })).toThrow(AgentError)
		expect(() => agent.setCompression({ keepRecentTurns: 1.5 })).toThrow(AgentError)
		expect(agent.snapshot.context.threshold).toBe(0.8)
	})

	it('rejects while a turn is running', async () => {
		const agent = new Agent({ llm: hangingLLM(), stream: false })

		const turn = agent.send('hi')
		expect(() => agent.setCompression({ threshold: 0.5 })).toThrow(AgentBusyError)
		agent.stop()
		await turn
	})
})
