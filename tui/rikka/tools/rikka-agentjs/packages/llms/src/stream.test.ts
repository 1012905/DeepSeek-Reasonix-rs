import { describe, expect, it, vi } from 'vitest'

import { LLMErrorCode } from './errors'
import { LLM } from './llm'
import {
	SSE_DONE,
	createFetchMock,
	hangingSseResponse,
	jsonResponse,
	sseData,
	sseResponse,
} from './testing/mock'
import type { LLMConfig, StreamEvent } from './types'

function makeLLM(overrides: Partial<LLMConfig> = {}) {
	const fetchMock = createFetchMock()
	const llm = new LLM({
		baseURL: 'http://test.local/v1',
		model: 'test-model',
		apiKey: 'sk-test',
		customFetch: fetchMock,
		retry: { maxRetries: 0 },
		...overrides,
	})
	return { llm, fetchMock }
}

const messages = [{ role: 'user' as const, content: 'hello' }]

function textDelta(text: string): string {
	return sseData({ choices: [{ index: 0, delta: { content: text } }] })
}

function reasoningDelta(text: string): string {
	return sseData({ choices: [{ index: 0, delta: { reasoning_content: text } }] })
}

function finishChunk(reason: string): string {
	return sseData({ choices: [{ index: 0, delta: {}, finish_reason: reason }] })
}

function usageChunk(usage: unknown): string {
	return sseData({ choices: [], usage })
}

/** 按相对时间下发 SSE 分片，配合 fake timers 验证静默计时 */
function timedSseResponse(chunks: { at: number; data: string }[]): Response {
	const encoder = new TextEncoder()
	const body = new ReadableStream<Uint8Array>({
		start(controller) {
			for (const chunk of chunks) {
				setTimeout(() => controller.enqueue(encoder.encode(chunk.data)), chunk.at)
			}
		},
	})
	return new Response(body, {
		status: 200,
		headers: { 'Content-Type': 'text/event-stream' },
	})
}

describe('streaming request', () => {
	it('sends stream flags and reads text deltas across arbitrary chunks', async () => {
		const { llm, fetchMock } = makeLLM()
		fetchMock.mockResolvedValue(
			sseResponse([
				': keep-alive\n\n',
				'data: {"choices":[{"index":0,"delta":{"content":"Hel',
				'lo"}}]}\r\n\r\n',
				textDelta(' world'),
				finishChunk('stop'),
				SSE_DONE,
			])
		)
		const events: StreamEvent[] = []

		const result = await llm.stream({ messages, onEvent: (event) => events.push(event) })

		const body = JSON.parse(fetchMock.mock.calls[0][1]?.body as string)
		expect(body.stream).toBe(true)
		expect(body.stream_options).toEqual({ include_usage: true })

		expect(result.message.content).toBe('Hello world')
		expect(result.finishReason).toBe('stop')
		expect(events.filter((event) => event.type === 'text-delta')).toEqual([
			{ type: 'text-delta', text: 'Hello' },
			{ type: 'text-delta', text: ' world' },
		])
		expect(events.at(-1)).toEqual({ type: 'finish', finishReason: 'stop' })
	})

	it('keeps the raw SSE text only when captureRaw is on', async () => {
		const chunks = [textDelta('hi'), finishChunk('stop'), SSE_DONE]
		const { llm, fetchMock } = makeLLM()
		fetchMock.mockResolvedValue(sseResponse(chunks))

		const plain = await llm.stream({ messages })

		expect(plain.rawResponse).toBeUndefined()

		fetchMock.mockResolvedValue(sseResponse(chunks))
		const captured = await llm.stream({ messages, captureRaw: true })

		expect(captured.rawResponse).toBe(chunks.join(''))
		expect(captured.message.content).toBe('hi')
	})

	it('keeps the stream alive when the host callback throws', async () => {
		const { llm, fetchMock } = makeLLM()
		fetchMock.mockResolvedValue(sseResponse([textDelta('hi'), finishChunk('stop'), SSE_DONE]))

		const result = await llm.stream({
			messages,
			onEvent: () => {
				throw new Error('host bug')
			},
		})

		expect(result.message.content).toBe('hi')
		expect(result.finishReason).toBe('stop')
	})

	it('emits reasoning deltas from both wire fields', async () => {
		const { llm, fetchMock } = makeLLM()
		fetchMock.mockResolvedValue(
			sseResponse([
				reasoningDelta('think '),
				sseData({ choices: [{ index: 0, delta: { reasoning: 'more' } }] }),
				textDelta('answer'),
				finishChunk('stop'),
				SSE_DONE,
			])
		)
		const events: StreamEvent[] = []

		const result = await llm.stream({ messages, onEvent: (event) => events.push(event) })

		expect(result.message.reasoning).toBe('think more')
		expect(result.message.content).toBe('answer')
		expect(events.filter((event) => event.type === 'reasoning-delta')).toEqual([
			{ type: 'reasoning-delta', text: 'think ' },
			{ type: 'reasoning-delta', text: 'more' },
		])
	})

	it('assembles multiple tool calls from interleaved deltas', async () => {
		const { llm, fetchMock } = makeLLM()
		fetchMock.mockResolvedValue(
			sseResponse([
				sseData({
					choices: [
						{
							index: 0,
							delta: {
								tool_calls: [
									{
										index: 0,
										id: 'call_a',
										type: 'function',
										function: { name: 'greet', arguments: '{"na' },
									},
								],
							},
						},
					],
				}),
				sseData({
					choices: [
						{
							index: 0,
							delta: {
								tool_calls: [
									{ index: 0, function: { arguments: 'me":"a"}' } },
									{ index: 1, id: 'call_b', function: { name: 'bye', arguments: '{}' } },
								],
							},
						},
					],
				}),
				finishChunk('tool_calls'),
				usageChunk({ prompt_tokens: 3, completion_tokens: 2, total_tokens: 5 }),
				SSE_DONE,
			])
		)
		const events: StreamEvent[] = []

		const result = await llm.stream({ messages, onEvent: (event) => events.push(event) })

		expect(result.finishReason).toBe('tool_calls')
		expect(result.message.toolCalls).toEqual([
			{ id: 'call_a', name: 'greet', arguments: '{"name":"a"}' },
			{ id: 'call_b', name: 'bye', arguments: '{}' },
		])
		expect(events.filter((event) => event.type === 'tool-call-delta')).toHaveLength(3)
		expect(events.filter((event) => event.type === 'usage')).toEqual([
			{
				type: 'usage',
				usage: { promptTokens: 3, completionTokens: 2, totalTokens: 5 },
			},
		])
	})

	it('emits finish once even when finish_reason repeats', async () => {
		const { llm, fetchMock } = makeLLM()
		fetchMock.mockResolvedValue(
			sseResponse([textDelta('hi'), finishChunk('stop'), finishChunk('stop'), SSE_DONE])
		)
		const events: StreamEvent[] = []

		await llm.stream({ messages, onEvent: (event) => events.push(event) })

		expect(events.filter((event) => event.type === 'finish')).toHaveLength(1)
	})

	it('finishes with stop when the provider sends neither finish_reason nor [DONE]', async () => {
		const { llm, fetchMock } = makeLLM()
		fetchMock.mockResolvedValue(sseResponse([textDelta('hi')]))
		const events: StreamEvent[] = []

		const result = await llm.stream({ messages, onEvent: (event) => events.push(event) })

		expect(result.finishReason).toBe('stop')
		expect(events.at(-1)).toEqual({ type: 'finish', finishReason: 'stop' })
	})

	it('parses a final frame without a trailing blank line', async () => {
		const { llm, fetchMock } = makeLLM()
		fetchMock.mockResolvedValue(
			sseResponse([textDelta('hi'), 'data: {"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}'])
		)

		const result = await llm.stream({ messages })

		expect(result.finishReason).toBe('stop')
	})

	it('drops tool calls on truncated streams', async () => {
		const { llm, fetchMock } = makeLLM()
		fetchMock.mockResolvedValue(
			sseResponse([
				sseData({
					choices: [
						{
							index: 0,
							delta: {
								tool_calls: [
									{ index: 0, id: 'call_a', function: { name: 'greet', arguments: '{"na' } },
								],
							},
						},
					],
				}),
				finishChunk('length'),
				SSE_DONE,
			])
		)

		const result = await llm.stream({ messages })

		expect(result.finishReason).toBe('length')
		expect(result.message.toolCalls).toBeUndefined()
	})

	it('aligns the finish event with assembled tool calls', async () => {
		const { llm, fetchMock } = makeLLM()
		fetchMock.mockResolvedValue(
			sseResponse([
				textDelta('hi'),
				sseData({ choices: [{ index: 0, delta: {}, finish_reason: 'tool_calls' }] }),
				SSE_DONE,
			])
		)
		const events: StreamEvent[] = []

		const result = await llm.stream({ messages, onEvent: (event) => events.push(event) })

		expect(result.finishReason).toBe('stop')
		expect(result.message.toolCalls).toBeUndefined()
		expect(events.at(-1)).toEqual({ type: 'finish', finishReason: 'stop' })
	})

	it('returns zero usage when no usage chunk arrives', async () => {
		const { llm, fetchMock } = makeLLM()
		fetchMock.mockResolvedValue(sseResponse([textDelta('hi'), finishChunk('stop'), SSE_DONE]))

		const result = await llm.stream({ messages })

		expect(result.usage).toEqual({ promptTokens: 0, completionTokens: 0, totalTokens: 0 })
	})
})

describe('streaming failures', () => {
	it('throws STREAM_ERROR for invalid JSON chunks', async () => {
		const { llm, fetchMock } = makeLLM()
		fetchMock.mockResolvedValue(sseResponse(['data: not-json\n\n', SSE_DONE]))

		await expect(llm.stream({ messages })).rejects.toMatchObject({
			code: LLMErrorCode.STREAM_ERROR,
		})
	})

	it('maps in-band error events', async () => {
		const rateLimited = makeLLM()
		rateLimited.fetchMock.mockResolvedValue(
			sseResponse([sseData({ error: { message: 'Rate limit exceeded', code: 'rate_limit' } })])
		)
		await expect(rateLimited.llm.stream({ messages })).rejects.toMatchObject({
			code: LLMErrorCode.RATE_LIMIT,
		})

		const unknown = makeLLM()
		unknown.fetchMock.mockResolvedValue(
			sseResponse([sseData({ error: { message: 'overloaded' } })])
		)
		await expect(unknown.llm.stream({ messages })).rejects.toMatchObject({
			code: LLMErrorCode.SERVER_ERROR,
		})
	})

	it('maps http failures to transport errors', async () => {
		const { llm, fetchMock } = makeLLM()
		fetchMock.mockResolvedValue(jsonResponse({ error: { message: 'oops' } }, 503))

		await expect(llm.stream({ messages })).rejects.toMatchObject({
			code: LLMErrorCode.SERVER_ERROR,
		})
	})

	it('throws INVALID_RESPONSE when the stream has no body', async () => {
		const { llm, fetchMock } = makeLLM()
		fetchMock.mockResolvedValue(new Response(null, { status: 200 }))

		await expect(llm.stream({ messages })).rejects.toMatchObject({
			code: LLMErrorCode.INVALID_RESPONSE,
		})
	})

	it('fails with NETWORK_ERROR and cancels the reader on idle timeout', async () => {
		vi.useFakeTimers()
		try {
			let cancelled = false
			const { llm, fetchMock } = makeLLM({
				idleTimeoutMs: 50,
			})
			fetchMock.mockResolvedValue(
				hangingSseResponse([textDelta('hi')], () => {
					cancelled = true
				})
			)

			const pending = llm.stream({ messages })
			const assertion = expect(pending).rejects.toMatchObject({
				code: LLMErrorCode.NETWORK_ERROR,
				message: expect.stringContaining('idle timeout'),
			})

			await vi.advanceTimersByTimeAsync(60)
			await assertion
			expect(cancelled).toBe(true)
		} finally {
			vi.useRealTimers()
		}
	})

	it('does not reset the idle timer on heartbeat frames', async () => {
		vi.useFakeTimers()
		try {
			const { llm, fetchMock } = makeLLM({ idleTimeoutMs: 50 })
			fetchMock.mockResolvedValue(
				timedSseResponse([
					{ at: 0, data: textDelta('hi') },
					{ at: 20, data: ': ping\n\n' },
					{ at: 30, data: sseData({ choices: [] }) },
					{ at: 40, data: sseData({ choices: [{ index: 0, delta: {} }] }) },
					{ at: 45, data: usageChunk({ total_tokens: 1 }) },
				])
			)

			const pending = llm.stream({ messages })
			const assertion = expect(pending).rejects.toMatchObject({
				code: LLMErrorCode.NETWORK_ERROR,
				message: expect.stringContaining('idle timeout'),
			})

			await vi.advanceTimersByTimeAsync(60)
			await assertion
		} finally {
			vi.useRealTimers()
		}
	})

	it('does not abort a long stream while model output keeps arriving', async () => {
		vi.useFakeTimers()
		try {
			const { llm, fetchMock } = makeLLM({ idleTimeoutMs: 300_000 })
			const chunks: { at: number; data: string }[] = []
			for (let at = 0; at <= 320_000; at += 40_000) {
				chunks.push({ at, data: textDelta('x') })
			}
			chunks.push({ at: 330_000, data: finishChunk('stop') })
			chunks.push({ at: 340_000, data: SSE_DONE })
			fetchMock.mockResolvedValue(timedSseResponse(chunks))

			const pending = llm.stream({ messages })
			await vi.advanceTimersByTimeAsync(350_000)
			await expect(pending).resolves.toMatchObject({ message: { content: 'xxxxxxxxx' } })
		} finally {
			vi.useRealTimers()
		}
	})

	it('fails with ABORTED when the external signal aborts mid-stream', async () => {
		const { llm, fetchMock } = makeLLM()
		const controller = new AbortController()
		let firstDelta: () => void = () => {}
		const sawDelta = new Promise<void>((resolve) => {
			firstDelta = resolve
		})
		fetchMock.mockResolvedValue(hangingSseResponse([textDelta('hi')]))

		const pending = llm.stream({
			messages,
			signal: controller.signal,
			onEvent: (event) => {
				if (event.type === 'text-delta') firstDelta()
			},
		})

		await sawDelta
		controller.abort()

		await expect(pending).rejects.toMatchObject({ code: LLMErrorCode.ABORTED })
	})
})
