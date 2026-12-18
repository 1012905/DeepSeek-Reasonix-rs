import { LLM, type LLMConfig } from '@rikka-agentjs/llms'
import * as z from 'zod/v4'
import { afterEach, describe, expect, it, vi } from 'vitest'

import { Agent } from './Agent'
import { AgentBusyError, AgentDisposedError, AgentError } from './errors'
import { callTool, createTestLLM, sseData, SSE_DONE, DEFAULT_CAPABILITIES } from './testing/mock'
import type { FakeReply } from './testing/mock'
import { tool } from './tools/registry'
import type {
	AgentActivity,
	AgentConfig,
	AgentMessage,
	AgentStreamDelta,
	ApprovalRequest,
	Tool,
} from './types'

function addTool(
	execute = vi.fn(async ({ a, b }: { a: number; b: number }) => ({
		content: String(a + b),
		value: { sum: a + b },
	}))
) {
	return tool({
		description: 'Add two numbers',
		inputSchema: z.object({ a: z.number(), b: z.number() }),
		outputSchema: z.object({ sum: z.number() }),
		execute,
	})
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

function toolMessage(agent: Agent): Extract<AgentMessage, { role: 'tool' }> | undefined {
	return agent.snapshot.messages.find(
		(message): message is Extract<AgentMessage, { role: 'tool' }> => message.role === 'tool'
	)
}

afterEach(() => {
	vi.restoreAllMocks()
})

describe('turn loop', () => {
	it('runs a text turn and exposes the snapshot', async () => {
		const { agent, bodies } = makeAgent([{ content: 'hello' }])

		const result = await agent.send('hi')

		expect(result).toEqual({ stopReason: 'completed', message: 'hello' })
		expect(agent.snapshot.status).toBe('idle')
		expect(agent.snapshot.messages.map((message) => message.role)).toEqual([
			'user',
			'assistant',
		])
		expect(agent.snapshot.usage).toMatchObject({
			promptTokens: 1,
			completionTokens: 1,
			totalTokens: 2,
		})
		expect(agent.snapshot.lastTurn).toEqual(result)
		expect(agent.snapshot.error).toBeNull()
		expect(bodies[0].messages[0].role).toBe('system')
		expect(bodies[0].messages.at(-1)).toMatchObject({ role: 'user', content: 'hi' })
		expect(bodies[0].tools).toBeUndefined()
	})

	it('executes native tool calls and continues the turn', async () => {
		const execute = vi.fn(async ({ a, b }: { a: number; b: number }) => ({
			content: String(a + b),
			value: { sum: a + b },
		}))
		const { agent, bodies } = makeAgent(
			[
				{ toolCalls: [callTool('add', { a: 1, b: 2 }, 'call_1')] },
				{ content: 'done' },
			],
			{ tools: { add: addTool(execute) } }
		)
		const calls: string[] = []
		const results: string[] = []
		agent.on('toolcall', (event) => calls.push(`${event.name}:${event.nested}`))
		agent.on('toolresult', (event) =>
			results.push(`${event.name}:${event.isError}:${event.nested}`)
		)

		const result = await agent.send('add')

		expect(result.stopReason).toBe('completed')
		expect(execute).toHaveBeenCalledWith(
			{ a: 1, b: 2 },
			{ signal: expect.any(AbortSignal), callId: 'call_1' }
		)
		expect(toolMessage(agent)).toMatchObject({ toolCallId: 'call_1', content: '3' })
		expect(bodies[1].messages).toContainEqual({
			role: 'tool',
			tool_call_id: 'call_1',
			content: '3',
		})
		expect(calls).toEqual(['add:false'])
		expect(results).toEqual(['add:false:false'])
	})

	it.each([
		['malformed JSON', '{oops', 'Invalid JSON arguments for tool "add"'],
		['schema mismatch', '{"a":"x"}', 'Invalid arguments for tool "add"'],
	])('returns an isError tool result for %s', async (_label, raw, expected) => {
		const execute = vi.fn()
		const { agent } = makeAgent(
			[
				{ toolCalls: [{ id: 'call_bad', name: 'add', arguments: raw }] },
				{ content: 'recovered' },
			],
			{ tools: { add: addTool(execute) } }
		)

		const result = await agent.send('go')

		expect(execute).not.toHaveBeenCalled()
		expect(toolMessage(agent)).toMatchObject({
			toolCallId: 'call_bad',
			isError: true,
			content: expect.stringContaining(expected),
		})
		expect(result.message).toBe('recovered')
	})

	it('returns an isError result when schema validation throws', async () => {
		const execute = vi.fn()
		const { agent } = makeAgent(
			[
				{ toolCalls: [callTool('broken', { a: 'x' }, 'call_broken')] },
				{ content: 'recovered' },
			],
			{
				tools: {
					broken: tool({
						description: 'Broken schema',
						inputSchema: z.object({
							a: z.string().refine(async () => true),
						}),
						execute,
					}),
				},
			}
		)

		const result = await agent.send('go')

		expect(execute).not.toHaveBeenCalled()
		expect(toolMessage(agent)).toMatchObject({
			toolCallId: 'call_broken',
			isError: true,
			content: expect.stringContaining('Invalid arguments for tool "broken"'),
		})
		expect(result.message).toBe('recovered')
	})

	it('backfills a tool result when the pipeline throws before returning', async () => {
		const broken: Tool = {
			description: 'Broken definition',
			inputSchema: z.object({}),
			get destructive(): boolean {
				throw new Error('bad definition')
			},
			execute: async () => ({ content: 'never' }),
		}
		const { agent } = makeAgent([{ toolCalls: [callTool('broken', {}, 'call_broken')] }], {
			tools: { broken },
		})

		const result = await agent.send('go')

		expect(result).toEqual({ stopReason: 'error', message: 'bad definition' })
		expect(toolMessage(agent)).toMatchObject({
			toolCallId: 'call_broken',
			isError: true,
			content: 'Tool execution failed before returning a result',
		})
	})

	it('reports unknown tools as error results', async () => {
		const { agent } = makeAgent([
			{ toolCalls: [callTool('missing', {})] },
			{ content: 'ok' },
		])

		await agent.send('go')

		expect(toolMessage(agent)).toMatchObject({
			isError: true,
			content: 'Unknown tool "missing"',
		})
	})

	it('stops at maxStepsPerTurn counted by model calls', async () => {
		const { agent, fetchMock } = makeAgent(
			[
				{ toolCalls: [callTool('add', { a: 1, b: 1 }, 'c1')] },
				{ toolCalls: [callTool('add', { a: 2, b: 2 }, 'c2')] },
				{ toolCalls: [callTool('add', { a: 3, b: 3 }, 'c3')] },
			],
			{ tools: { add: addTool() }, maxStepsPerTurn: 2 }
		)

		const result = await agent.send('loop')

		expect(result.stopReason).toBe('max-steps')
		expect(fetchMock).toHaveBeenCalledTimes(2)
		expect(
			agent.snapshot.messages.filter((message) => message.role === 'tool')
		).toHaveLength(2)
	})

	it('records runtime errors without throwing from send', async () => {
		const { agent } = makeAgent([{ status: 500, error: 'boom' }])

		const result = await agent.send('hi')

		expect(result).toEqual({
			stopReason: 'error',
			message: expect.stringContaining('HTTP 500'),
		})
		expect(agent.snapshot.error).toMatchObject({
			code: 'SERVER_ERROR',
			retryable: true,
			status: 500,
			message: expect.stringContaining('HTTP 500'),
		})
		expect(agent.snapshot.status).toBe('idle')
	})

	it('resets messages and usage', async () => {
		const { agent } = makeAgent([{ content: 'one' }])
		await agent.send('a')

		agent.reset()

		expect(agent.snapshot.messages).toEqual([])
		expect(agent.snapshot.usage.totalTokens).toBe(0)
		expect(agent.snapshot.lastTurn).toBeNull()
	})

	it('backfills ids for initial messages', async () => {
		const initial: AgentMessage[] = [
			{ id: '', role: 'user', content: 'seed', createdAt: 1 },
			{ id: 'keep', role: 'assistant', content: 'ok', createdAt: 2 },
		]
		const { agent } = makeAgent([{ content: 'next' }], { initialMessages: initial })

		expect(agent.snapshot.messages[0].id).not.toBe('')
		expect(agent.snapshot.messages[1].id).toBe('keep')
		await agent.send('hi')
		expect(agent.snapshot.messages).toHaveLength(4)
	})
})

describe('approval', () => {
	const removeTool = (execute = vi.fn(async () => ({ content: 'removed' }))) =>
		tool({
			description: 'Remove a record',
			inputSchema: z.object({ id: z.string() }),
			destructive: true,
			execute,
		})

	it('waits for approval before running destructive tools', async () => {
		const execute = vi.fn(async () => ({ content: 'removed' }))
		let resolveApproval!: (value: boolean) => void
		const approve = vi.fn(
			() =>
				new Promise<boolean>((resolve) => {
					resolveApproval = resolve
				})
		)
		const { agent } = makeAgent(
			[
				{ toolCalls: [callTool('remove', { id: '1' }, 'call_rm')] },
				{ content: 'ok' },
			],
			{ tools: { remove: removeTool(execute) }, approve }
		)
		const approvals: (ApprovalRequest | null)[] = []
		agent.on('approval', (request) => approvals.push(request))

		const turn = agent.send('remove it')
		await vi.waitFor(() => expect(agent.snapshot.pendingApproval).not.toBeNull())

		expect(agent.snapshot.pendingApproval).toMatchObject({
			id: 'call_rm',
			tool: 'remove',
			args: { id: '1' },
		})
		expect(execute).not.toHaveBeenCalled()

		resolveApproval(true)
		await expect(turn).resolves.toMatchObject({ stopReason: 'completed' })

		expect(execute).toHaveBeenCalledOnce()
		expect(agent.snapshot.pendingApproval).toBeNull()
		expect(approvals).toHaveLength(2)
		expect(approvals[1]).toBeNull()
	})

	it('returns a denial result when approval is rejected', async () => {
		const execute = vi.fn()
		const { agent } = makeAgent(
			[
				{ toolCalls: [callTool('remove', { id: '1' }, 'call_rm')] },
				{ content: 'ok' },
			],
			{ tools: { remove: removeTool(execute) }, approve: async () => false }
		)

		await agent.send('remove it')

		expect(execute).not.toHaveBeenCalled()
		expect(toolMessage(agent)).toMatchObject({
			isError: true,
			content: 'User denied execution',
		})
	})

	it('executes destructive tools when no approve callback is configured', async () => {
		const execute = vi.fn(async () => ({ content: 'removed' }))
		const { agent } = makeAgent(
			[
				{ toolCalls: [callTool('remove', { id: '1' }, 'call_rm')] },
				{ content: 'ok' },
			],
			{ tools: { remove: removeTool(execute) } }
		)

		await agent.send('remove it')

		expect(execute).toHaveBeenCalledOnce()
	})

	it('aborts a pending approval on stop and fills the tool result', async () => {
		const execute = vi.fn()
		const approve = vi.fn(() => new Promise<boolean>(() => {}))
		const { agent } = makeAgent(
			[{ toolCalls: [callTool('remove', { id: '1' }, 'call_rm')] }],
			{ tools: { remove: removeTool(execute) }, approve }
		)

		const turn = agent.send('remove it')
		await vi.waitFor(() => expect(agent.snapshot.pendingApproval).not.toBeNull())
		agent.stop()

		await expect(turn).resolves.toMatchObject({ stopReason: 'stopped' })
		expect(execute).not.toHaveBeenCalled()
		expect(agent.snapshot.pendingApproval).toBeNull()
		expect(toolMessage(agent)).toMatchObject({
			isError: true,
			content: 'Turn aborted before execution',
		})
	})
})

describe('abort', () => {
	it('stops a running turn', async () => {
		const agent = new Agent({ llm: hangingLLM(), stream: false })

		const turn = agent.send('hi')
		agent.stop()

		await expect(turn).resolves.toMatchObject({ stopReason: 'stopped' })
		expect(agent.snapshot.status).toBe('idle')
		expect(agent.snapshot.error).toBeNull()
	})

	it('rejects a second send while running', async () => {
		const agent = new Agent({ llm: hangingLLM(), stream: false })
		const turn = agent.send('hi')

		await expect(agent.send('again')).rejects.toBeInstanceOf(AgentBusyError)
		agent.stop()
		await turn
	})

	it('does not reuse the previous turn text when stopped before a reply', async () => {
		const { agent } = makeAgent([{ content: 'Hello' }])
		await agent.send('first')

		const turn = agent.send('second')
		agent.stop()

		await expect(turn).resolves.toEqual({ stopReason: 'stopped', message: '' })
	})
})

describe('snapshot', () => {
	it('replaces snapshots without mutating published ones', async () => {
		const { agent } = makeAgent([{ content: 'one' }, { content: 'two' }])
		await agent.send('a')
		const first = agent.snapshot

		await agent.send('b')

		expect(first.messages).toHaveLength(2)
		expect(first).not.toBe(agent.snapshot)
		expect(Object.isFrozen(first)).toBe(true)
		expect(Object.isFrozen(first.messages)).toBe(true)
	})

	it('updates the snapshot before dispatching events', async () => {
		const { agent } = makeAgent(
			[
				{ toolCalls: [callTool('add', { a: 1, b: 2 }, 'call_1')] },
				{ content: 'done' },
			],
			{ tools: { add: addTool() } }
		)
		const sequence: string[] = []
		agent.on('change', (snapshot) => {
			if (snapshot.activity?.type === 'executing') sequence.push('change')
		})
		agent.on('activity', (activity) => {
			if (activity.type === 'executing') sequence.push('activity')
		})
		agent.on('toolcall', () => sequence.push('toolcall'))
		const observed: { activity: string; hasTool: boolean }[] = []
		agent.on('toolresult', () => {
			observed.push({
				activity: agent.snapshot.activity?.type ?? 'none',
				hasTool: agent.snapshot.messages.some((message) => message.role === 'tool'),
			})
		})

		await agent.send('go')

		expect(sequence).toEqual(['change', 'activity', 'toolcall'])
		expect(observed).toEqual([{ activity: 'executed', hasTool: true }])
	})

	it('keeps the last snapshot after dispose and blocks further use', async () => {
		const { agent } = makeAgent([{ content: 'ok' }])
		const dispose = vi.fn()
		agent.on('dispose', dispose)

		agent.dispose()

		expect(dispose).toHaveBeenCalledOnce()
		await expect(agent.send('x')).rejects.toBeInstanceOf(AgentDisposedError)
		expect(() => agent.reset()).toThrowError(AgentDisposedError)
	})
})

describe('prompt and context', () => {
	it('composes base, plugin, agent context and plugin context in order', async () => {
		const setup = vi.fn()
		const dispose = vi.fn()
		const { agent, bodies } = makeAgent([{ content: 'ok' }], {
			systemPrompt: 'base prompt',
			contexts: [{ label: 'runtime', provide: async () => 'agent context' }],
			plugins: [
				{
					name: 'p1',
					systemPrompt: 'plugin prompt',
					context: () => 'plugin context',
					setup,
					dispose,
				},
			],
		})

		await agent.send('hi')

		const system = bodies[0].messages[0].content as string
		expect(system.indexOf('base prompt')).toBeLessThan(system.indexOf('plugin prompt'))
		expect(system.indexOf('plugin prompt')).toBeLessThan(system.indexOf('agent context'))
		expect(system.indexOf('agent context')).toBeLessThan(system.indexOf('plugin context'))
		expect(setup).toHaveBeenCalledWith(agent)

		agent.dispose()
		expect(dispose).toHaveBeenCalledOnce()
	})

	it('rebuilds function system prompts on every model call', async () => {
		const systemPrompt = vi.fn(() => 'base')
		const { agent } = makeAgent(
			[
				{ toolCalls: [callTool('add', { a: 1, b: 2 })] },
				{ content: 'ok' },
			],
			{ systemPrompt, tools: { add: addTool() } }
		)

		await agent.send('go')

		expect(systemPrompt).toHaveBeenCalledTimes(2)
	})

	it('skips failing context callbacks with a warning', async () => {
		const activities: AgentActivity[] = []
		const { agent } = makeAgent([{ content: 'ok' }], {
			contexts: [
				{
					label: 'failing',
					provide: () => {
						throw new Error('ctx fail')
					},
				},
			],
		})
		agent.on('activity', (activity) => activities.push(activity))

		await agent.send('hi')

		expect(activities).toContainEqual({
			type: 'warning',
			message: 'Context callback failed: ctx fail',
		})
	})

	it('passes generation options to every request', async () => {
		const { agent, bodies } = makeAgent([{ content: 'ok' }], {
			generation: { temperature: 0.3, maxTokens: 100 },
		})

		await agent.send('hi')

		expect(bodies[0].temperature).toBe(0.3)
		expect(bodies[0].max_tokens).toBe(100)
	})
})

describe('streaming', () => {
	it('emits deltas and assembles the final message', async () => {
		const test = createTestLLM(
			[
				{
					sse: [
						sseData({ choices: [{ index: 0, delta: { reasoning_content: 'think ' } }] }),
						sseData({ choices: [{ index: 0, delta: { content: 'He' } }] }),
						sseData({ choices: [{ index: 0, delta: { content: 'llo' } }] }),
						sseData({ choices: [{ index: 0, delta: {}, finish_reason: 'stop' }] }),
						SSE_DONE,
					],
				},
			],
			{ capabilities: { ...DEFAULT_CAPABILITIES, streaming: true } }
		)
		const agent = new Agent({ llm: test.llm })
		const deltas: AgentStreamDelta[] = []
		agent.on('stream', (delta) => deltas.push(delta))

		const result = await agent.send('hi')

		expect(result.message).toBe('Hello')
		expect(deltas.map((delta) => delta.textDelta).filter(Boolean)).toEqual(['He', 'llo'])
		expect(deltas.map((delta) => delta.reasoningDelta).filter(Boolean)).toEqual(['think '])
		expect(agent.snapshot.streaming).toBeNull()
		expect(agent.snapshot.messages.at(-1)).toMatchObject({
			role: 'assistant',
			content: 'Hello',
			reasoning: 'think ',
		})
		expect(test.bodies[0].stream).toBe(true)
	})

	it('falls back to chat when the model cannot stream', async () => {
		const { agent, bodies } = makeAgent([{ content: 'hi' }], { stream: true })
		const activities: AgentActivity[] = []
		agent.on('activity', (activity) => activities.push(activity))

		await agent.send('hello')

		expect(
			activities.some(
				(activity) =>
					activity.type === 'warning' && activity.message.includes('does not support streaming')
			)
		).toBe(true)
		expect(bodies[0].stream).toBeUndefined()
	})
})

describe('setLLM', () => {
	it('switches models between turns and keeps history', async () => {
		const { agent } = makeAgent([{ content: 'one' }])
		await agent.send('a')

		const next = createTestLLM([{ content: 'three' }], { model: 'next-model' })
		const changes: string[] = []
		agent.on('modelchange', (model) => changes.push(model.model))

		agent.setLLM(next.llm)

		expect(agent.snapshot.model?.model).toBe('next-model')
		expect(agent.snapshot.messages).toHaveLength(2)
		expect(changes).toEqual(['next-model'])
		await expect(agent.send('b')).resolves.toMatchObject({ message: 'three' })
	})

	it('rejects switching while a turn is running', async () => {
		const agent = new Agent({ llm: hangingLLM(), stream: false })
		const turn = agent.send('hi')

		expect(() => agent.setLLM(hangingLLM())).toThrowError(AgentBusyError)
		agent.stop()
		await turn
	})

	it('requires tools on the new model when the conversation uses them', async () => {
		const { agent } = makeAgent(
			[
				{ toolCalls: [callTool('add', { a: 1, b: 2 })] },
				{ content: 'ok' },
			],
			{ tools: { add: addTool() } }
		)
		await agent.send('go')

		const textOnly = createTestLLM([], {
			capabilities: { ...DEFAULT_CAPABILITIES, tools: false },
		})

		expect(() => agent.setLLM(textOnly.llm)).toThrowError(/tools/)
	})

	it('requires vision on the new model when history has images', async () => {
		const test = createTestLLM([{ content: 'seen' }, { content: 'next' }], {
			capabilities: { ...DEFAULT_CAPABILITIES, vision: true },
		})
		const agent = new Agent({ llm: test.llm, stream: false })
		await agent.send({ text: 'look', images: [{ url: 'https://example.com/a.png' }] })

		const visionless = createTestLLM([], {
			capabilities: { ...DEFAULT_CAPABILITIES, vision: false },
		})

		expect(() => agent.setLLM(visionless.llm)).toThrowError(/vision/)
		expect(agent.snapshot.model?.capabilities.vision).toBe(true)
		await expect(agent.send('continue')).resolves.toMatchObject({ message: 'next' })
	})
})

describe('compression', () => {
	const history = (): AgentMessage[] => [
		{ id: 'u1', role: 'user', content: 'x'.repeat(80), createdAt: 1 },
		{ id: 'a1', role: 'assistant', content: 'x'.repeat(80), createdAt: 2 },
		{ id: 'u2', role: 'user', content: 'x'.repeat(80), createdAt: 3 },
		{ id: 'a2', role: 'assistant', content: 'x'.repeat(80), createdAt: 4 },
	]

	function compressionAgent(replies: FakeReply[], config: Partial<AgentConfig> = {}) {
		const test = createTestLLM(replies, {
			capabilities: { ...DEFAULT_CAPABILITIES, contextWindow: 100 },
		})
		const agent = new Agent({
			llm: test.llm,
			stream: false,
			initialMessages: history(),
			compression: { threshold: 0.5, keepRecentTurns: 1 },
			...config,
		})
		return { ...test, agent }
	}

	it('replaces older turns with a summary and counts its usage', async () => {
		const activities: AgentActivity[] = []
		const { agent, bodies } = compressionAgent([
			{ content: 'summary text' },
			{ content: 'answer' },
		])
		agent.on('activity', (activity) => activities.push(activity))

		const result = await agent.send('go')

		expect(result).toEqual({ stopReason: 'completed', message: 'answer' })
		expect(agent.snapshot.messages[0]).toMatchObject({
			role: 'system',
			content: expect.stringContaining('summary text'),
		})
		expect(agent.snapshot.messages.slice(1).map((message) => message.role)).toEqual([
			'user',
			'assistant',
		])
		expect(agent.snapshot.usage.totalTokens).toBe(4)
		expect(activities).toContainEqual({ type: 'compressing' })
		expect(bodies[0].tools).toBeUndefined()
		expect(bodies[1].messages[1]).toMatchObject({
			role: 'system',
			content: expect.stringContaining('summary text'),
		})
	})

	it('falls back to dropping old turns and warns when summarization fails', async () => {
		const activities: AgentActivity[] = []
		const { agent } = compressionAgent([{ status: 500, error: 'boom' }, { content: 'answer' }])
		agent.on('activity', (activity) => activities.push(activity))

		const result = await agent.send('go')

		expect(result.stopReason).toBe('completed')
		expect(
			activities.some(
				(activity) =>
					activity.type === 'warning' &&
					activity.message.includes('History compression failed')
			)
		).toBe(true)
		expect(agent.snapshot.messages.map((message) => message.role)).toEqual([
			'user',
			'assistant',
		])
		expect(agent.snapshot.usage.totalTokens).toBe(2)
	})

	it('compresses on the next turn after setLLM shrinks the context window', async () => {
		const initial = createTestLLM([])
		const agent = new Agent({
			llm: initial.llm,
			stream: false,
			initialMessages: history(),
		})
		const smaller = createTestLLM([{ content: 'summary text' }, { content: 'reply' }], {
			model: 'small-model',
			capabilities: { ...DEFAULT_CAPABILITIES, contextWindow: 100 },
		})

		agent.setLLM(smaller.llm)
		const result = await agent.send('go')

		expect(result.message).toBe('reply')
		expect(agent.snapshot.messages[0].role).toBe('system')
		expect(smaller.bodies).toHaveLength(2)
	})
})

describe('retry activity', () => {
	it('surfaces retries as activity events', async () => {
		const test = createTestLLM([{ status: 500 }, { content: 'ok' }], {
			retry: { maxRetries: 1, baseDelayMs: 1, maxDelayMs: 2 },
		})
		const agent = new Agent({ llm: test.llm, stream: false })
		const activities: AgentActivity[] = []
		agent.on('activity', (activity) => activities.push(activity))

		const result = await agent.send('hi')

		expect(result.stopReason).toBe('completed')
		expect(activities).toContainEqual({ type: 'retrying', attempt: 1, maxAttempts: 1 })
	})
})

describe('multimodal input', () => {
	it('sends text and image parts when vision is enabled', async () => {
		const test = createTestLLM([{ content: 'ok' }], {
			capabilities: { ...DEFAULT_CAPABILITIES, vision: true },
		})
		const agent = new Agent({ llm: test.llm, stream: false })

		await agent.send({
			text: 'what is this',
			images: [{ url: 'data:image/png;base64,AAA', mimeType: 'image/png', detail: 'high' }],
		})

		expect(agent.snapshot.messages[0]).toMatchObject({
			role: 'user',
			content: [
				{ type: 'text', text: 'what is this' },
				{
					type: 'image',
					url: 'data:image/png;base64,AAA',
					mimeType: 'image/png',
					detail: 'high',
				},
			],
		})
		expect(test.bodies[0].messages.at(-1)).toEqual({
			role: 'user',
			content: [
				{ type: 'text', text: 'what is this' },
				{
					type: 'image_url',
					image_url: { url: 'data:image/png;base64,AAA', detail: 'high' },
				},
			],
		})
	})

	it('rejects empty image urls before starting a turn', async () => {
		const { agent } = makeAgent([])

		await expect(agent.send({ text: 'hi', images: [{ url: '  ' }] })).rejects.toThrowError(
			/image url/
		)
		expect(agent.snapshot.status).toBe('idle')
	})

	it('rejects images before writing history when vision is disabled', async () => {
		const { agent } = makeAgent([{ content: 'ok' }])

		await expect(
			agent.send({ text: 'hi', images: [{ url: 'https://example.com/a.png' }] })
		).rejects.toThrowError(/vision/)
		expect(agent.snapshot.messages).toHaveLength(0)
		expect(agent.snapshot.error).toBeNull()

		await expect(agent.send('hello')).resolves.toMatchObject({
			stopReason: 'completed',
			message: 'ok',
		})
	})

	it('rejects initial messages with images when vision is disabled', () => {
		const test = createTestLLM([])
		const history: AgentMessage[] = [
			{
				id: 'u1',
				role: 'user',
				content: [
					{ type: 'text', text: 'what is this' },
					{ type: 'image', url: 'https://example.com/a.png' },
				],
				createdAt: 1,
			},
		]

		expect(
			() => new Agent({ llm: test.llm, stream: false, initialMessages: history })
		).toThrowError(/vision/)
	})
})

describe('turn and step correlation', () => {
	it('tags tool events with the current turn and step', async () => {
		const { agent } = makeAgent(
			[
				{ toolCalls: [callTool('add', { a: 1, b: 2 }, 'call_1')] },
				{ content: 'done' },
			],
			{ tools: { add: addTool() } }
		)
		const starts: string[] = []
		const ends: string[] = []
		const calls: { turnId: string; stepId: string }[] = []
		agent.on('turnstart', (event) => starts.push(event.turnId))
		agent.on('turnend', (event) => ends.push(event.turnId))
		agent.on('toolcall', (event) =>
			calls.push({ turnId: event.turnId, stepId: event.stepId })
		)

		await agent.send('go')

		expect(starts).toHaveLength(1)
		expect(ends).toEqual(starts)
		expect(calls).toHaveLength(1)
		expect(calls[0].turnId).toBe(starts[0])
		expect(calls[0].stepId).toMatch(/^step_/)
	})

	it('emits turnend after the snapshot returns to idle', async () => {
		const { agent } = makeAgent([{ content: 'done' }])
		const seen: { status: string; lastTurn: unknown }[] = []
		agent.on('turnend', () => {
			seen.push({ status: agent.snapshot.status, lastTurn: agent.snapshot.lastTurn })
		})

		await agent.send('go')

		expect(seen).toEqual([
			{ status: 'idle', lastTurn: { stopReason: 'completed', message: 'done' } },
		])
	})
})

describe('construction', () => {
	function llm(config: Partial<LLMConfig> = {}): LLM {
		return createTestLLM([], config).llm
	}

	it('requires llm capabilities', () => {
		expect(
			() => new Agent({ llm: llm({ capabilities: undefined }), stream: false })
		).toThrowError(/capabilities/)
	})

	it('rejects tools when the model cannot use them', () => {
		expect(
			() =>
				new Agent({
					llm: llm({ capabilities: { ...DEFAULT_CAPABILITIES, tools: false } }),
					stream: false,
					tools: { add: addTool() },
				})
		).toThrowError(/tools/)
	})

	it('rejects code presentation without a runtime', () => {
		expect(
			() => new Agent({ llm: llm(), stream: false, presentation: 'code' })
		).toThrowError(/codeRuntime/)
	})

	it('rejects a reserved run_code tool in code presentation', () => {
		const runtime = {
			language: 'javascript' as const,
			isolation: 'inline' as const,
			retainsState: false,
			run: async () => ({ output: [] }),
			dispose: async () => {},
		}
		expect(
			() =>
				new Agent({
					llm: llm(),
					stream: false,
					presentation: 'code',
					codeRuntime: runtime,
					tools: { run_code: addTool() },
				})
		).toThrowError(/reserved/)
	})

	it('rejects duplicate tool names across plugins', () => {
		expect(
			() =>
				new Agent({
					llm: llm(),
					stream: false,
					tools: { add: addTool() },
					plugins: [{ name: 'p', tools: { add: addTool() } }],
				})
		).toThrowError(/Duplicate tool name/)
	})

	it.each([
		['maxStepsPerTurn', { maxStepsPerTurn: 0 }],
		['compression.threshold', { compression: { threshold: 1.5 } }],
		['compression.keepRecentTurns', { compression: { keepRecentTurns: 0 } }],
	])('rejects invalid %s', (_label, overrides) => {
		expect(
			() => new Agent({ llm: llm(), stream: false, ...(overrides as Partial<AgentConfig>) })
		).toThrowError(AgentError)
	})
})
