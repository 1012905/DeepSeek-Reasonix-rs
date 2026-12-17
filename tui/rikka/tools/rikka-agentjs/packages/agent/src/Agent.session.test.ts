import { LLM } from '@rikka-agentjs/llms'
import * as z from 'zod/v4'
import { afterEach, describe, expect, it, vi } from 'vitest'

import { Agent } from './Agent'
import { AgentBusyError, AgentError } from './errors'
import {
	DEFAULT_CAPABILITIES,
	SSE_DONE,
	callTool,
	createTestLLM,
	sseData,
	type FakeReply,
} from './testing/mock'
import { tool } from './tools/registry'
import type { AgentConfig, AgentMessage } from './types'

function makeAgent(replies: FakeReply[], config: Partial<AgentConfig> = {}) {
	const test = createTestLLM(replies)
	const agent = new Agent({ llm: test.llm, stream: false, ...config })
	return { ...test, agent }
}

function addTool() {
	return tool({
		description: 'Add two numbers',
		inputSchema: z.object({ a: z.number() }),
		execute: async ({ a }) => ({ content: String(a) }),
	})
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

/** 返回一个先推入若干帧、随后保持打开的 SSE 响应，用于在流中途 stop */
function openStreamLLM(chunks: string[]): LLM {
	const fetchMock = vi.fn<typeof fetch>(async () => {
		const encoder = new TextEncoder()
		const body = new ReadableStream<Uint8Array>({
			start(controller) {
				for (const chunk of chunks) controller.enqueue(encoder.encode(chunk))
			},
		})
		return new Response(body, {
			status: 200,
			headers: { 'Content-Type': 'text/event-stream' },
		})
	})
	return new LLM({
		baseURL: 'http://test.local/v1',
		model: 'test-model',
		customFetch: fetchMock,
		capabilities: { ...DEFAULT_CAPABILITIES, streaming: true },
		retry: { maxRetries: 0, baseDelayMs: 1, maxDelayMs: 2 },
	})
}

function textChunk(text: string): string {
	return sseData({ choices: [{ index: 0, delta: { content: text } }] })
}

afterEach(() => {
	vi.restoreAllMocks()
})

describe('setGeneration', () => {
	it('updates model info and applies to the next request', async () => {
		const { agent, bodies } = makeAgent([{ content: 'one' }, { content: 'two' }])
		const changes: (string | undefined)[] = []
		agent.on('modelchange', (model) =>
			changes.push(model.generation ? JSON.stringify(model.generation) : undefined)
		)

		agent.setGeneration({ temperature: 0.2, maxTokens: 64 })

		expect(agent.snapshot.model?.generation).toEqual({ temperature: 0.2, maxTokens: 64 })
		expect(changes).toEqual(['{"temperature":0.2,"maxTokens":64}'])
		await agent.send('hi')
		expect(bodies[0].temperature).toBe(0.2)
		expect(bodies[0].max_tokens).toBe(64)

		agent.setGeneration(undefined)

		expect(agent.snapshot.model?.generation).toBeUndefined()
		expect(changes.at(-1)).toBeUndefined()
		await agent.send('again')
		expect(bodies[1].temperature).toBeUndefined()
		expect(bodies[1].max_tokens).toBeUndefined()
	})

	it('rejects changing generation while a turn is running', async () => {
		const agent = new Agent({ llm: hangingLLM(), stream: false })
		const turn = agent.send('hi')

		expect(() => agent.setGeneration({ temperature: 0.1 })).toThrow(AgentBusyError)

		agent.stop()
		await turn
	})
})

describe('setReasoning', () => {
	it('switches the level in place and keeps the rest of the model config', async () => {
		const { agent, bodies } = makeAgent([{ content: 'one' }, { content: 'two' }])
		const changes: (string | undefined)[] = []
		agent.on('modelchange', (model) => changes.push(model.reasoning))
		const baseURL = agent.snapshot.model?.baseURL

		agent.setReasoning('high')

		expect(agent.snapshot.model?.reasoning).toBe('high')
		expect(agent.snapshot.model?.baseURL).toBe(baseURL)
		expect(changes).toEqual(['high'])
		await agent.send('hi')
		expect(bodies[0].reasoning_effort).toBe('high')

		agent.setReasoning('')

		expect(agent.snapshot.model?.reasoning).toBeUndefined()
		await agent.send('again')
		expect(bodies[1].reasoning_effort).toBeUndefined()
	})

	it('rejects changing reasoning while a turn is running', async () => {
		const agent = new Agent({ llm: hangingLLM(), stream: false })
		const turn = agent.send('hi')

		expect(() => agent.setReasoning('low')).toThrow(AgentBusyError)

		agent.stop()
		await turn
	})
})

describe('updateLLM', () => {
	it('原地换模型与能力位，保留密钥、地址与 transport', async () => {
		const test = createTestLLM([{ content: 'one' }], { apiKey: 'sk-test' })
		const agent = new Agent({ llm: test.llm, stream: false })
		const baseURL = agent.snapshot.model?.baseURL

		agent.updateLLM({
			model: 'next-model',
			capabilities: { ...DEFAULT_CAPABILITIES, contextWindow: 4096, vision: true },
		})

		expect(agent.snapshot.model).toMatchObject({
			model: 'next-model',
			baseURL,
			hasApiKey: true,
			capabilities: { contextWindow: 4096, vision: true },
		})

		await agent.send('hi')

		expect(test.bodies[0].model).toBe('next-model')
		const headers = test.fetchMock.mock.calls[0][1]?.headers as Record<string, string>
		expect(headers.Authorization).toBe('Bearer sk-test')
	})

	it('rejects disabling capabilities the conversation still needs', () => {
		const withTools = new Agent({
			llm: createTestLLM([], { capabilities: { ...DEFAULT_CAPABILITIES } }).llm,
			tools: { add: addTool() },
			stream: false,
		})

		expect(() =>
			withTools.updateLLM({ capabilities: { ...DEFAULT_CAPABILITIES, tools: false } })
		).toThrow(AgentError)
		expect(withTools.snapshot.model?.capabilities.tools).toBe(true)
	})

	it('rejects updating the model config while a turn is running', async () => {
		const agent = new Agent({ llm: hangingLLM(), stream: false })
		const turn = agent.send('hi')

		expect(() => agent.updateLLM({ model: 'next-model' })).toThrow(AgentBusyError)

		agent.stop()
		await turn
	})
})

describe('rewind', () => {
	it('drops the target message and everything after it', async () => {
		const { agent } = makeAgent([{ content: 'one' }])
		await agent.send('first')
		const userId = agent.snapshot.messages[0].id

		agent.rewind(userId)

		expect(agent.snapshot.messages).toHaveLength(0)
		expect(agent.snapshot.lastTurn).toBeNull()
	})

	it('sends the truncated history on the next turn', async () => {
		const { agent, bodies } = makeAgent([{ content: 'one' }, { content: 'two' }])
		await agent.send('first')
		agent.rewind(agent.snapshot.messages[0].id)

		await agent.send('second')

		expect(bodies[1].messages).toHaveLength(2)
		expect(bodies[1].messages[1].content).toBe('second')
		expect(JSON.stringify(bodies[1].messages)).not.toContain('first')
	})

	it('removes an assistant whose tool results were cut off', async () => {
		const agent = new Agent({
			llm: createTestLLM([{ toolCalls: [callTool('add', { a: 1 })] }, { content: 'done' }])
				.llm,
			tools: { add: addTool() },
			stream: false,
		})
		await agent.send('calc')
		const toolMessage = agent.snapshot.messages.find((message) => message.role === 'tool')!

		agent.rewind(toolMessage.id)

		expect(agent.snapshot.messages.map((message) => message.role)).toEqual(['user'])
	})

	it('clears the previous error', async () => {
		const { agent } = makeAgent([{ status: 500, error: 'boom' }])
		await agent.send('hi')
		expect(agent.snapshot.error).not.toBeNull()

		agent.rewind(agent.snapshot.messages[0].id)

		expect(agent.snapshot.error).toBeNull()
	})

	it('rejects unknown ids and running turns', async () => {
		const { agent } = makeAgent([{ content: 'one' }])
		expect(() => agent.rewind('missing')).toThrow(AgentError)

		const running = new Agent({ llm: hangingLLM(), stream: false })
		const turn = running.send('hi')
		expect(() => running.rewind('x')).toThrow(AgentBusyError)
		running.stop()
		await turn
	})
})

describe('regenerate', () => {
	it('reuses the last user message and replaces the reply', async () => {
		const { agent, bodies } = makeAgent([{ content: 'one' }, { content: 'two' }])
		await agent.send('hello')
		const userId = agent.snapshot.messages[0].id
		const starts: string[] = []
		agent.on('turnstart', (event) => starts.push(event.userMessageId))

		const result = await agent.regenerate()

		expect(result.message).toBe('two')
		expect(starts).toEqual([userId])
		expect(agent.snapshot.messages.map((message) => message.role)).toEqual([
			'user',
			'assistant',
		])
		expect(agent.snapshot.messages[0].id).toBe(userId)
		expect(bodies[1].messages).toHaveLength(2)
		expect(bodies[1].messages[1].content).toBe('hello')
	})

	it('drops tool messages from the previous attempt', async () => {
		const agent = new Agent({
			llm: createTestLLM([
				{ toolCalls: [callTool('add', { a: 1 })] },
				{ content: 'done' },
				{ content: 'again' },
			]).llm,
			tools: { add: addTool() },
			stream: false,
		})
		await agent.send('calc')

		await agent.regenerate()

		expect(agent.snapshot.messages.map((message) => message.role)).toEqual([
			'user',
			'assistant',
		])
	})

	it('requires a user message and an idle agent', async () => {
		const { agent } = makeAgent([])
		await expect(agent.regenerate()).rejects.toBeInstanceOf(AgentError)

		const running = new Agent({ llm: hangingLLM(), stream: false })
		const turn = running.send('hi')
		await expect(running.regenerate()).rejects.toBeInstanceOf(AgentBusyError)
		running.stop()
		await turn
	})
})

describe('replaceMessages', () => {
	it('replaces history, fills ids and restores usage', () => {
		const { agent } = makeAgent([])
		const messages: AgentMessage[] = [
			{ id: '', role: 'user', content: 'hi', createdAt: 1 },
			{ id: 'a1', role: 'assistant', content: 'yo', createdAt: 2 },
		]

		agent.replaceMessages(messages, {
			usage: { promptTokens: 5, completionTokens: 6, totalTokens: 11 },
		})

		expect(agent.snapshot.messages).toHaveLength(2)
		expect(agent.snapshot.messages[0].id).not.toBe('')
		expect(agent.snapshot.messages[1].id).toBe('a1')
		expect(agent.snapshot.usage.totalTokens).toBe(11)
		expect(agent.snapshot.lastTurn).toBeNull()
	})

	it('clears usage when no usage is provided', async () => {
		const { agent } = makeAgent([{ content: 'one' }])
		await agent.send('hi')
		expect(agent.snapshot.usage.totalTokens).toBeGreaterThan(0)

		agent.replaceMessages([])

		expect(agent.snapshot.usage.totalTokens).toBe(0)
		expect(agent.snapshot.messages).toHaveLength(0)
	})

	it('rejects images and tool history the model cannot handle', () => {
		const { agent } = makeAgent([])
		const withImage: AgentMessage[] = [
			{
				id: 'u1',
				role: 'user',
				content: [{ type: 'image', url: 'http://img' }],
				createdAt: 1,
			},
		]
		expect(() => agent.replaceMessages(withImage)).toThrow(/vision/)

		const noTools = new Agent({
			llm: createTestLLM([], { capabilities: { ...DEFAULT_CAPABILITIES, tools: false } }).llm,
			stream: false,
		})
		const withTools: AgentMessage[] = [
			{
				id: 'a1',
				role: 'assistant',
				content: null,
				toolCalls: [{ id: 'c1', name: 'add', arguments: '{}' }],
				createdAt: 1,
			},
			{ id: 't1', role: 'tool', toolCallId: 'c1', content: '1', createdAt: 2 },
		]
		expect(() => noTools.replaceMessages(withTools)).toThrow(/tools/)
	})

	it('drops an incomplete tool tail from the restored history', () => {
		const { agent } = makeAgent([])
		const dangling: AgentMessage[] = [
			{ id: 'u1', role: 'user', content: 'hi', createdAt: 1 },
			{
				id: 'a1',
				role: 'assistant',
				content: null,
				toolCalls: [{ id: 'c1', name: 'add', arguments: '{}' }],
				createdAt: 2,
			},
		]
		const complete: AgentMessage[] = [
			...dangling,
			{ id: 't1', role: 'tool', toolCallId: 'c1', content: '1', createdAt: 3 },
		]

		agent.replaceMessages(dangling)
		expect(agent.snapshot.messages.map((message) => message.role)).toEqual(['user'])

		agent.replaceMessages(complete)
		expect(agent.snapshot.messages.map((message) => message.role)).toEqual([
			'user',
			'assistant',
			'tool',
		])
	})

	it('rejects while a turn is running', async () => {
		const agent = new Agent({ llm: hangingLLM(), stream: false })
		const turn = agent.send('hi')
		expect(() => agent.replaceMessages([])).toThrow(AgentBusyError)
		agent.stop()
		await turn
	})
})

describe('interrupted stream', () => {
	it('keeps the partial answer and marks it interrupted', async () => {
		const agent = new Agent({ llm: openStreamLLM([textChunk('He'), textChunk('llo')]) })
		let seen = ''
		const bothDeltas = new Promise<void>((resolve) => {
			agent.on('stream', (delta) => {
				seen += delta.textDelta ?? ''
				if (seen === 'Hello') resolve()
			})
		})

		const turn = agent.send('hi')
		await bothDeltas
		agent.stop()
		const result = await turn

		expect(result).toMatchObject({ stopReason: 'stopped', message: 'Hello' })
		const messages = agent.snapshot.messages
		expect(messages).toHaveLength(2)
		expect(messages[1]).toMatchObject({
			role: 'assistant',
			content: 'Hello',
			interrupted: true,
		})
		expect(agent.snapshot.streaming).toBeNull()
		expect(agent.snapshot.error).toBeNull()
	})

	it('does not add an assistant message when stopped before any text', async () => {
		const agent = new Agent({ llm: openStreamLLM([]) })
		const turn = agent.send('hi')
		await vi.waitFor(() => expect(agent.snapshot.status).toBe('running'))

		agent.stop()

		await expect(turn).resolves.toMatchObject({ stopReason: 'stopped' })
		expect(agent.snapshot.messages.map((message) => message.role)).toEqual(['user'])
	})

	it('keeps the partial answer when the stream fails', async () => {
		const agent = new Agent({
			llm: openStreamLLM([textChunk('He'), sseData({ error: { message: 'boom' } })]),
		})

		const result = await agent.send('hi')

		expect(result).toMatchObject({ stopReason: 'error', message: 'boom' })
		expect(agent.snapshot.messages.at(-1)).toMatchObject({
			role: 'assistant',
			content: 'He',
			interrupted: true,
		})
		expect(agent.snapshot.error?.message).toBe('boom')
	})
})

describe('stream commits', () => {
	it('coalesces rapid deltas while keeping every stream event', async () => {
		vi.useFakeTimers()
		try {
			const chunks = Array.from({ length: 60 }, (_, index) => textChunk(String(index % 10)))
			chunks.push(
				sseData({ choices: [{ index: 0, delta: {}, finish_reason: 'stop' }] }),
				SSE_DONE
			)
			const agent = new Agent({ llm: openStreamLLM(chunks) })
			let commits = 0
			let deltas = 0
			agent.subscribe(() => {
				commits += 1
			})
			agent.on('stream', () => {
				deltas += 1
			})

			const result = await agent.send('go')

			expect(deltas).toBe(60)
			expect(result.message).toHaveLength(60)
			expect(commits).toBeLessThan(20)
			expect(agent.snapshot.messages.at(-1)).toMatchObject({
				role: 'assistant',
				content: result.message,
			})
		} finally {
			vi.useRealTimers()
		}
	})

	it('publishes a coalesced snapshot while the stream is still open', async () => {
		vi.useFakeTimers()
		try {
			const agent = new Agent({ llm: openStreamLLM([textChunk('He'), textChunk('llo')]) })
			const drafts: string[] = []
			agent.subscribe((snapshot) => {
				if (snapshot.streaming) drafts.push(snapshot.streaming.text)
			})
			const streamed = new Promise<void>((resolve) => {
				let text = ''
				agent.on('stream', (delta) => {
					text += delta.textDelta ?? ''
					if (text === 'Hello') resolve()
				})
			})

			const turn = agent.send('hi')
			await streamed
			expect(drafts).not.toContain('Hello')

			await vi.advanceTimersByTimeAsync(20)
			expect(drafts).toContain('Hello')

			agent.stop()
			await expect(turn).resolves.toMatchObject({ stopReason: 'stopped' })
		} finally {
			vi.useRealTimers()
		}
	})
})
