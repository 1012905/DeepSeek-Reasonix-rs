import type {
	CodeBindingFunction,
	CodeRunRequest,
	CodeRunResult,
	CodeRuntime,
} from '@rikka-agentjs/code-runtime'
import * as z from 'zod/v4'
import { describe, expect, it } from 'vitest'

import { Agent } from './Agent'
import { AgentError } from './errors'
import {
	DEFAULT_CAPABILITIES,
	SSE_DONE,
	callTool,
	createTestLLM,
	sseData,
	type FakeReply,
} from './testing/mock'
import { tool } from './tools/registry'
import type {
	AgentConfig,
	AgentMessage,
	AgentTrace,
	LLMRequestEvent,
	LLMResponseEvent,
} from './types'

class FakeCodeRuntime implements CodeRuntime {
	readonly language = 'javascript' as const
	readonly isolation = 'inline' as const
	readonly retainsState = false

	run(request: CodeRunRequest): Promise<CodeRunResult> {
		const tools = request.bindings.tools as unknown as Record<string, CodeBindingFunction>
		return tools.echo({ text: 'hi' }).then((value) => ({
			value,
			output: [{ type: 'text' as const, text: 'echoed' }],
		}))
	}

	async dispose(): Promise<void> {}
}

const echoTool = tool({
	description: 'Echo a value',
	inputSchema: z.object({ text: z.string() }),
	outputSchema: z.object({ echoed: z.string() }),
	execute: async ({ text }: { text: string }) => ({
		content: `echo:${text}`,
		value: { echoed: text },
	}),
})

function makeAgent(replies: FakeReply[], config: Partial<AgentConfig> = {}) {
	const test = createTestLLM(replies)
	const agent = new Agent({ llm: test.llm, stream: false, tools: { echo: echoTool }, ...config })
	return { ...test, agent }
}

describe('agent.trace', () => {
	it('records turn, step and tool entries with the wire request', async () => {
		const { agent } = makeAgent(
			[{ toolCalls: [callTool('echo', { text: 'hi' }, 'call_1')] }, { content: 'done' }],
			{ systemPrompt: 'BASE PROMPT' }
		)

		const result = await agent.send('hello')

		expect(result).toMatchObject({ stopReason: 'completed', message: 'done' })
		expect(agent.trace.turns).toHaveLength(1)

		const turn = agent.trace.turns[0]
		expect(turn).toMatchObject({
			index: 0,
			userMessageId: agent.snapshot.messages[0].id,
			result: { stopReason: 'completed', message: 'done' },
		})
		expect(turn.endedAt).toBeGreaterThan(0)
		expect(turn.steps).toHaveLength(2)

		const [first, second] = turn.steps
		expect(first).toMatchObject({
			turnId: turn.id,
			index: 0,
			request: { toolCount: 1 },
			timing: {},
		})
		expect(first.prompt.text).toContain('BASE PROMPT')
		expect(first.prompt.segments[0]).toMatchObject({ source: 'base' })
		expect(first.request.messages).toHaveLength(2)
		expect(first.request.messages[0]).toMatchObject({ role: 'system' })
		expect(first.response).toMatchObject({
			content: null,
			finishReason: 'tool_calls',
			usage: { totalTokens: 2 },
		})
		expect(first.toolCalls).toHaveLength(1)
		expect(first.toolCalls[0]).toMatchObject({
			id: 'call_1',
			name: 'echo',
			args: { text: 'hi' },
			content: 'echo:hi',
			isError: false,
			nested: false,
		})
		expect(first.toolCalls[0].endedAt).toBeGreaterThan(0)

		expect(second.index).toBe(1)
		expect(second.prompt.text).toContain('BASE PROMPT')
		expect(second.request.messages).toHaveLength(4)
		expect(second.response).toMatchObject({ content: 'done', finishReason: 'stop' })
		expect(second.toolCalls).toEqual([])
	})

	it('keeps the trace out of the snapshot and caches the value between changes', async () => {
		const { agent } = makeAgent([{ content: 'ok' }])

		expect('trace' in agent.snapshot).toBe(false)

		await agent.send('hello')
		const cached = agent.trace

		expect(agent.trace).toBe(cached)

		await agent.send('again')
		expect(agent.trace).not.toBe(cached)
	})

	it('records first-token timing and raw wire text when captureRaw is on', async () => {
		const test = createTestLLM(
			[
				{
					sse: [
						sseData({ choices: [{ index: 0, delta: { reasoning_content: 'think' } }] }),
						sseData({ choices: [{ index: 0, delta: { content: 'hi' } }] }),
						sseData({ choices: [{ index: 0, delta: {}, finish_reason: 'stop' }] }),
						SSE_DONE,
					],
				},
			],
			{ capabilities: { ...DEFAULT_CAPABILITIES, streaming: true } }
		)
		const agent = new Agent({ llm: test.llm, trace: { captureRaw: true } })

		await agent.send('go')

		const step = agent.trace.turns[0].steps[0]
		expect(step.timing.firstTokenAt).toBeTypeOf('number')
		expect(step.timing.firstReasoningAt).toBeTypeOf('number')
		expect(step.rawResponse).toMatchObject({ truncated: false })
		expect(step.rawResponse?.text).toContain('data:')
		expect(step.rawRequest?.text).toContain('"model":"test-model"')
		expect(step.rawRequest?.truncated).toBe(false)
	})

	it('omits raw text unless captureRaw is enabled', async () => {
		const { agent } = makeAgent([{ content: 'ok' }])

		await agent.send('hello')

		const step = agent.trace.turns[0].steps[0]
		expect(step.rawRequest).toBeUndefined()
		expect(step.rawResponse).toBeUndefined()
	})

	it('truncates raw text within one shared budget per step', async () => {
		const { agent } = makeAgent([{ content: 'ok' }], {
			trace: { captureRaw: true, maxBytesPerStep: 32 },
		})

		await agent.send('hello')

		const step = agent.trace.turns[0].steps[0]
		expect(step.rawRequest).toMatchObject({ truncated: true })
		expect(step.rawResponse?.truncated).toBe(true)
		const totalBytes = new TextEncoder().encode(
			(step.rawRequest?.text ?? '') + (step.rawResponse?.text ?? '')
		).length
		expect(totalBytes).toBeLessThanOrEqual(32)
	})

	it('links nested tool calls to the run_code call', async () => {
		const test = createTestLLM([
			{
				toolCalls: [
					callTool(
						'run_code',
						{ code: 'return await tools.echo({ text: "hi" })', description: 'echo once' },
						'call_code'
					),
				],
			},
			{ content: 'done' },
		])
		const agent = new Agent({
			llm: test.llm,
			stream: false,
			presentation: 'code',
			codeRuntime: new FakeCodeRuntime(),
			tools: { echo: echoTool },
		})

		await agent.send('go')

		const step = agent.trace.turns[0].steps[0]
		expect(step.toolCalls).toHaveLength(2)
		expect(step.toolCalls[0]).toMatchObject({ id: 'call_code', name: 'run_code', nested: false })
		expect(step.toolCalls[1]).toMatchObject({
			name: 'tools.echo',
			nested: true,
			parentId: 'call_code',
			content: 'echo:hi',
		})
	})

	it('drops the oldest turns beyond maxTurns but keeps absolute indexes', async () => {
		const { agent } = makeAgent([{ content: 'one' }, { content: 'two' }], {
			trace: { maxTurns: 1 },
		})

		await agent.send('first')
		await agent.send('second')

		expect(agent.trace.turns).toHaveLength(1)
		expect(agent.trace.turns[0].index).toBe(1)
		expect(agent.trace.turns[0].result).toMatchObject({ message: 'two' })
	})

	it('notifies trace subscribers on every structural change', async () => {
		const { agent } = makeAgent(
			[{ toolCalls: [callTool('echo', { text: 'hi' }, 'call_1')] }, { content: 'done' }]
		)
		const seen: AgentTrace[] = []
		agent.subscribeTrace((trace) => seen.push(trace))

		await agent.send('hello')

		expect(seen.length).toBeGreaterThanOrEqual(6)
		expect(seen[0].turns[0].steps).toEqual([])
		expect(seen.at(-1)).toEqual(agent.trace)
		expect(seen.at(-1)?.turns[0].steps[0].toolCalls[0].content).toBe('echo:hi')
	})

	it('updates trace and cumulative usage before tool and llm events', async () => {
		const { agent } = makeAgent(
			[{ toolCalls: [callTool('echo', { text: 'hi' }, 'call_1')] }, { content: 'done' }]
		)
		const toolCallCounts: number[] = []
		const toolContents: (string | undefined)[] = []
		const usageTotals: number[] = []
		agent.on('toolcall', () => {
			toolCallCounts.push(agent.trace.turns[0].steps[0].toolCalls.length)
		})
		agent.on('toolresult', () => {
			toolContents.push(agent.trace.turns[0].steps[0].toolCalls[0].content)
		})
		agent.on('llmresponse', () => {
			usageTotals.push(agent.snapshot.usage.totalTokens)
		})

		await agent.send('hello')

		expect(toolCallCounts).toEqual([1])
		expect(toolContents).toEqual(['echo:hi'])
		expect(usageTotals).toEqual([2, 4])
	})

	it('stays empty when trace is disabled', async () => {
		const { agent } = makeAgent([{ content: 'ok' }], { trace: { enabled: false } })
		const seen: AgentTrace[] = []
		agent.subscribeTrace((trace) => seen.push(trace))

		await agent.send('hello')

		expect(agent.trace.turns).toEqual([])
		expect(seen).toEqual([])
	})

	it('clears the trace when history is replaced', async () => {
		const { agent } = makeAgent([{ content: 'ok' }, { content: 'again' }])
		const seen: AgentTrace[] = []
		agent.subscribeTrace((trace) => seen.push(trace))

		await agent.send('hello')
		expect(agent.trace.turns).toHaveLength(1)

		agent.reset()

		expect(agent.trace.turns).toEqual([])
		expect(seen.at(-1)?.turns).toEqual([])
	})

	it('records step errors and the resulting turn result', async () => {
		const { agent } = makeAgent([{ status: 500, error: 'boom' }])

		const result = await agent.send('hello')

		expect(result.stopReason).toBe('error')
		const turn = agent.trace.turns[0]
		expect(turn.result).toMatchObject({ stopReason: 'error' })
		expect(turn.steps[0].error).toMatchObject({
			code: 'SERVER_ERROR',
			retryable: true,
			status: 500,
		})
		expect(turn.steps[0].response).toBeUndefined()
	})

	it('attaches the automatic compression archive to the following step', async () => {
		const history: AgentMessage[] = [
			{ id: 'u0', role: 'user', content: 'x'.repeat(80), createdAt: 1 },
			{ id: 'a0', role: 'assistant', content: 'x'.repeat(80), createdAt: 2 },
			{ id: 'u1', role: 'user', content: 'x'.repeat(80), createdAt: 3 },
			{ id: 'a1', role: 'assistant', content: 'x'.repeat(80), createdAt: 4 },
		]
		const test = createTestLLM([{ content: 'summary text' }, { content: 'reply' }], {
			capabilities: { ...DEFAULT_CAPABILITIES, contextWindow: 200 },
		})
		const agent = new Agent({
			llm: test.llm,
			stream: false,
			systemPrompt: 'x'.repeat(400),
			initialMessages: history,
			compression: { threshold: 0.5, keepRecentTurns: 1 },
		})

		await agent.send('go')

		const step = agent.trace.turns[0].steps[0]
		expect(step.compression).toMatchObject({ summary: 'summary text' })
		expect(step.compression?.archived).toEqual(history)
		expect(step.compression?.afterTokens).toBeLessThan(step.compression?.beforeTokens ?? 0)
		expect(step.request.messages[1]).toMatchObject({ role: 'system' })
	})

	it('emits llmrequest and llmresponse with the recorded ids', async () => {
		const { agent } = makeAgent([{ content: 'ok' }])
		const requests: LLMRequestEvent[] = []
		const responses: LLMResponseEvent[] = []
		agent.on('llmrequest', (event) => requests.push(event))
		agent.on('llmresponse', (event) => responses.push(event))

		await agent.send('hello')

		const turn = agent.trace.turns[0]
		const step = turn.steps[0]
		expect(requests).toHaveLength(1)
		expect(requests[0]).toMatchObject({
			turnId: turn.id,
			stepId: step.id,
			messageCount: 2,
			toolCount: 1,
		})
		expect(requests[0].prompt.text).toBe(step.prompt.text)
		expect(responses).toHaveLength(1)
		expect(responses[0]).toMatchObject({
			turnId: turn.id,
			stepId: step.id,
			finishReason: 'stop',
			usage: { totalTokens: 2 },
		})
		expect(responses[0].durationMs).toBeGreaterThanOrEqual(0)
	})

	it('validates trace options at construction', () => {
		const { llm } = createTestLLM([])

		expect(() => new Agent({ llm, trace: { maxTurns: 0 } })).toThrow(AgentError)
		expect(() => new Agent({ llm, trace: { maxBytesPerStep: -1 } })).toThrow(AgentError)
		expect(() => new Agent({ llm, trace: { maxTurns: 1.5 } })).toThrow(AgentError)
	})
})
