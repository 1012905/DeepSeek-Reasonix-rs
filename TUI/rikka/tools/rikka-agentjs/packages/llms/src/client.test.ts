import { describe, expect, it, vi } from 'vitest'
import * as z from 'zod/v4'

import { createRequestGuard } from './client'
import { LLMErrorCode } from './errors'
import { LLM } from './llm'
import {
	abortError,
	createFetchMock,
	getSentBody,
	getSentInit,
	jsonResponse,
	textResponse,
} from './testing/mock'
import type { LLMConfig, Message } from './types'
import { zodToToolSchema } from './utils'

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

function textCompletion(content: string, finishReason = 'stop', usage?: unknown) {
	return {
		choices: [{ finish_reason: finishReason, message: { content } }],
		usage: usage ?? { prompt_tokens: 10, completion_tokens: 5, total_tokens: 15 },
	}
}

const messages: Message[] = [{ role: 'user', content: 'hello' }]

describe('request construction', () => {
	it('posts to /chat/completions with auth and JSON headers', async () => {
		const { llm, fetchMock } = makeLLM()
		fetchMock.mockResolvedValue(jsonResponse(textCompletion('hi')))

		await llm.chat({ messages })

		const [url, init] = fetchMock.mock.calls[0]
		expect(url).toBe('http://test.local/v1/chat/completions')
		expect(init?.method).toBe('POST')
		expect(init?.headers).toMatchObject({
			'Content-Type': 'application/json',
			Authorization: 'Bearer sk-test',
		})
	})

	it('trims trailing slashes from baseURL', async () => {
		const { llm, fetchMock } = makeLLM({ baseURL: 'http://test.local/v1///' })
		fetchMock.mockResolvedValue(jsonResponse(textCompletion('hi')))

		await llm.chat({ messages })

		expect(fetchMock.mock.calls[0][0]).toBe('http://test.local/v1/chat/completions')
	})

	it('omits Authorization when apiKey is empty', async () => {
		const { llm, fetchMock } = makeLLM({ apiKey: undefined })
		fetchMock.mockResolvedValue(jsonResponse(textCompletion('hi')))

		await llm.chat({ messages })

		expect((getSentInit(fetchMock).headers as Record<string, string>).Authorization).toBeUndefined()
	})

	it('merges custom headers over defaults', async () => {
		const { llm, fetchMock } = makeLLM({ headers: { 'X-Trace': '1', Authorization: 'Custom x' } })
		fetchMock.mockResolvedValue(jsonResponse(textCompletion('hi')))

		await llm.chat({ messages })

		expect(getSentInit(fetchMock).headers).toMatchObject({
			'X-Trace': '1',
			Authorization: 'Custom x',
		})
	})

	it('serializes all message roles to wire format', async () => {
		const { llm, fetchMock } = makeLLM()
		fetchMock.mockResolvedValue(jsonResponse(textCompletion('hi')))
		const history: Message[] = [
			{ role: 'system', content: 'sys' },
			{ role: 'user', content: 'hi' },
			{
				role: 'assistant',
				content: null,
				toolCalls: [{ id: 'call_1', name: 'greet', arguments: '{"name":"a"}' }],
			},
			{ role: 'tool', toolCallId: 'call_1', content: 'ok' },
		]

		await llm.chat({ messages: history })

		expect(getSentBody(fetchMock).messages).toEqual([
			{ role: 'system', content: 'sys' },
			{ role: 'user', content: 'hi' },
			{
				role: 'assistant',
				content: null,
				tool_calls: [
					{ id: 'call_1', type: 'function', function: { name: 'greet', arguments: '{"name":"a"}' } },
				],
			},
			{ role: 'tool', tool_call_id: 'call_1', content: 'ok' },
		])
	})

	it('serializes text and image content parts', async () => {
		const { llm, fetchMock } = makeLLM()
		fetchMock.mockResolvedValue(jsonResponse(textCompletion('hi')))
		const history: Message[] = [
			{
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
			},
		]

		await llm.chat({ messages: history })

		expect(getSentBody(fetchMock).messages).toEqual([
			{
				role: 'user',
				content: [
					{ type: 'text', text: 'what is this' },
					{
						type: 'image_url',
						image_url: { url: 'data:image/png;base64,AAA', detail: 'high' },
					},
				],
			},
		])
	})

	it('rejects file content parts before sending', async () => {
		const { llm, fetchMock } = makeLLM()
		const history: Message[] = [
			{
				role: 'user',
				content: [
					{
						type: 'file',
						name: 'report.pdf',
						url: 'https://example.com/report.pdf',
						mimeType: 'application/pdf',
					},
				],
			},
		]

		await expect(llm.chat({ messages: history })).rejects.toMatchObject({
			code: LLMErrorCode.CONFIG_ERROR,
		})
		expect(fetchMock).not.toHaveBeenCalled()
	})

	it('rejects image content parts when vision is disabled', async () => {
		const { llm, fetchMock } = makeLLM({
			capabilities: {
				tools: true,
				streaming: true,
				reasoning: false,
				namedToolChoice: true,
				contextWindow: 8192,
				vision: false,
			},
		})
		const history: Message[] = [
			{ role: 'user', content: [{ type: 'image', url: 'https://example.com/a.png' }] },
		]

		await expect(llm.chat({ messages: history })).rejects.toMatchObject({
			code: LLMErrorCode.CONFIG_ERROR,
		})
		expect(fetchMock).not.toHaveBeenCalled()
	})

	it('writes reasoning verbatim and omits it for empty values', async () => {
		const none = makeLLM({ reasoning: 'none' })
		none.fetchMock.mockResolvedValue(jsonResponse(textCompletion('hi')))
		await none.llm.chat({ messages })
		expect(getSentBody(none.fetchMock).reasoning_effort).toBe('none')

		const custom = makeLLM({ reasoning: 'ultra' })
		custom.fetchMock.mockResolvedValue(jsonResponse(textCompletion('hi')))
		await custom.llm.chat({ messages })
		expect(getSentBody(custom.fetchMock).reasoning_effort).toBe('ultra')

		const empty = makeLLM({ reasoning: '' })
		empty.fetchMock.mockResolvedValue(jsonResponse(textCompletion('hi')))
		await empty.llm.chat({ messages })
		expect(getSentBody(empty.fetchMock).reasoning_effort).toBeUndefined()

		const omitted = makeLLM()
		omitted.fetchMock.mockResolvedValue(jsonResponse(textCompletion('hi')))
		await omitted.llm.chat({ messages })
		expect(getSentBody(omitted.fetchMock).reasoning_effort).toBeUndefined()
	})

	it('replays reasoning_content only when capabilities.replayReasoning is on', async () => {
		const tool = zodToToolSchema('greet', {
			description: 'greet',
			inputSchema: z.object({ name: z.string() }),
		})
		const history: Message[] = [
			{ role: 'assistant', content: 'answer', reasoning: 'thought' },
			{ role: 'user', content: 'next' },
		]
		const capabilities = (replayReasoning: boolean) => ({
			tools: true,
			streaming: true,
			reasoning: true,
			namedToolChoice: true,
			contextWindow: 8192,
			vision: false,
			replayReasoning,
		})

		const enabled = makeLLM({ model: 'any-model', capabilities: capabilities(true) })
		enabled.fetchMock.mockResolvedValue(jsonResponse(textCompletion('hi')))
		await enabled.llm.chat({ messages: history, tools: [tool] })
		expect((getSentBody(enabled.fetchMock).messages as any[])[0].reasoning_content).toBe(
			'thought'
		)

		const noTools = makeLLM({ model: 'any-model', capabilities: capabilities(true) })
		noTools.fetchMock.mockResolvedValue(jsonResponse(textCompletion('hi')))
		await noTools.llm.chat({ messages: history })
		expect((getSentBody(noTools.fetchMock).messages as any[])[0].reasoning_content).toBe(
			'thought'
		)

		const disabled = makeLLM({ model: 'any-model', capabilities: capabilities(false) })
		disabled.fetchMock.mockResolvedValue(jsonResponse(textCompletion('hi')))
		await disabled.llm.chat({ messages: history, tools: [tool] })
		expect(
			(getSentBody(disabled.fetchMock).messages as any[])[0].reasoning_content
		).toBeUndefined()

		const absent = makeLLM()
		absent.fetchMock.mockResolvedValue(jsonResponse(textCompletion('hi')))
		await absent.llm.chat({ messages: history, tools: [tool] })
		expect((getSentBody(absent.fetchMock).messages as any[])[0].reasoning_content).toBeUndefined()
	})

	it('serializes tools and tool choices', async () => {
		const { llm, fetchMock } = makeLLM()
		fetchMock.mockResolvedValue(jsonResponse(textCompletion('hi')))
		const tool = zodToToolSchema('greet', {
			description: 'greet',
			inputSchema: z.object({ name: z.string() }),
		})

		await llm.chat({ messages, tools: [tool], toolChoice: { name: 'greet' } })

		const body = getSentBody(fetchMock)
		expect(body.tools).toEqual([
			{
				type: 'function',
				function: {
					name: 'greet',
					description: 'greet',
					parameters: {
						type: 'object',
						properties: { name: { type: 'string' } },
						required: ['name'],
						additionalProperties: false,
					},
				},
			},
		])
		expect(body.tool_choice).toEqual({ type: 'function', function: { name: 'greet' } })
	})

	it('downgrades named tool choice when the model lacks the capability', async () => {
		const { llm, fetchMock } = makeLLM({
			capabilities: {
				tools: true,
				streaming: true,
				reasoning: false,
				namedToolChoice: false,
				contextWindow: 8192,
				vision: false,
			},
		})
		fetchMock.mockResolvedValue(jsonResponse(textCompletion('hi')))
		const tool = zodToToolSchema('greet', { description: '', inputSchema: z.object({}) })

		await llm.chat({ messages, tools: [tool], toolChoice: { name: 'greet' } })

		expect(getSentBody(fetchMock).tool_choice).toBe('required')
	})

	it('omits tools and tool_choice when no tools are given', async () => {
		const { llm, fetchMock } = makeLLM()
		fetchMock.mockResolvedValue(jsonResponse(textCompletion('hi')))

		await llm.chat({ messages, toolChoice: 'required' })

		const body = getSentBody(fetchMock)
		expect(body.tools).toBeUndefined()
		expect(body.tool_choice).toBeUndefined()
	})

	it('maps generation options to snake_case only when provided', async () => {
		const { llm, fetchMock } = makeLLM()
		fetchMock.mockResolvedValue(jsonResponse(textCompletion('hi')))

		await llm.chat({
			messages,
			generation: { temperature: 0.2, maxTokens: 128, topP: 0.9 },
		})

		expect(getSentBody(fetchMock)).toMatchObject({
			temperature: 0.2,
			max_tokens: 128,
			top_p: 0.9,
		})
	})

	it('applies transformRequestBody in place and as a replacement', async () => {
		const inPlace = makeLLM({
			transformRequestBody: (body) => {
				body.custom_flag = 42
			},
		})
		inPlace.fetchMock.mockResolvedValue(jsonResponse(textCompletion('hi')))
		await inPlace.llm.chat({ messages })
		expect(getSentBody(inPlace.fetchMock).custom_flag).toBe(42)

		const replacement = makeLLM({ transformRequestBody: () => ({ replaced: true }) })
		replacement.fetchMock.mockResolvedValue(jsonResponse(textCompletion('hi')))
		await replacement.llm.chat({ messages })
		expect(getSentBody(replacement.fetchMock)).toEqual({ replaced: true })
	})

	it('wraps transformRequestBody and transformResponse throws as CONFIG_ERROR', async () => {
		const request = makeLLM({
			transformRequestBody: () => {
				throw new Error('bad transform')
			},
		})
		await expect(request.llm.chat({ messages })).rejects.toMatchObject({
			code: LLMErrorCode.CONFIG_ERROR,
		})
		expect(request.fetchMock).not.toHaveBeenCalled()

		const response = makeLLM({
			transformResponse: () => {
				throw new Error('bad response')
			},
		})
		response.fetchMock.mockResolvedValue(jsonResponse(textCompletion('hi')))
		await expect(response.llm.chat({ messages })).rejects.toMatchObject({
			code: LLMErrorCode.CONFIG_ERROR,
		})
	})

	it('applies transformResponse before parsing', async () => {
		const { llm, fetchMock } = makeLLM({
			transformResponse: () => textCompletion('transformed'),
		})
		fetchMock.mockResolvedValue(jsonResponse({ unexpected: true }))

		const result = await llm.chat({ messages })

		expect(result.message.content).toBe('transformed')
	})
})

describe('response parsing', () => {
	it('returns text content, finish reason and usage', async () => {
		const { llm, fetchMock } = makeLLM()
		const payload = textCompletion('hello')
		fetchMock.mockResolvedValue(jsonResponse(payload))

		const result = await llm.chat({ messages })

		expect(result.message).toEqual({ role: 'assistant', content: 'hello' })
		expect(result.finishReason).toBe('stop')
		expect(result.usage).toEqual({ promptTokens: 10, completionTokens: 5, totalTokens: 15 })
		expect(result.rawRequest).toMatchObject({ model: 'test-model' })
		expect(result.rawResponse).toEqual(payload)
	})

	it('keeps multiple tool calls with raw argument strings', async () => {
		const { llm, fetchMock } = makeLLM()
		fetchMock.mockResolvedValue(
			jsonResponse({
				choices: [
					{
						finish_reason: 'tool_calls',
						message: {
							content: null,
							tool_calls: [
								{
									id: 'call_1',
									type: 'function',
									function: { name: 'greet', arguments: '{"name":"a"}' },
								},
								{
									id: 'call_2',
									type: 'function',
									function: { name: 'bye', arguments: '{}' },
								},
							],
						},
					},
				],
			})
		)

		const result = await llm.chat({ messages })

		expect(result.finishReason).toBe('tool_calls')
		expect(result.message.content).toBeNull()
		expect(result.message.toolCalls).toEqual([
			{ id: 'call_1', name: 'greet', arguments: '{"name":"a"}' },
			{ id: 'call_2', name: 'bye', arguments: '{}' },
		])
	})

	it('generates ids and empty arguments for incomplete tool calls', async () => {
		const { llm, fetchMock } = makeLLM()
		fetchMock.mockResolvedValue(
			jsonResponse({
				choices: [
					{
						finish_reason: 'tool_calls',
						message: { tool_calls: [{ type: 'function', function: { name: 'greet' } }] },
					},
				],
			})
		)

		const result = await llm.chat({ messages })

		expect(result.message.toolCalls?.[0].id).toMatch(/^call_/)
		expect(result.message.toolCalls?.[0].arguments).toBe('')
	})

	it('drops tool calls on truncated responses', async () => {
		const { llm, fetchMock } = makeLLM()
		fetchMock.mockResolvedValue(
			jsonResponse({
				choices: [
					{
						finish_reason: 'length',
						message: {
							tool_calls: [
								{ id: 'call_1', function: { name: 'greet', arguments: '{"na' } },
							],
						},
					},
				],
			})
		)

		const result = await llm.chat({ messages })

		expect(result.finishReason).toBe('length')
		expect(result.message.toolCalls).toBeUndefined()
	})

	it('aligns finish reason with parsed tool calls', async () => {
		const declaredButEmpty = makeLLM()
		declaredButEmpty.fetchMock.mockResolvedValue(
			jsonResponse({
				choices: [{ finish_reason: 'tool_calls', message: { content: 'hi', tool_calls: [] } }],
			})
		)
		const emptyTurn = await declaredButEmpty.llm.chat({ messages })
		expect(emptyTurn.finishReason).toBe('stop')
		expect(emptyTurn.message.toolCalls).toBeUndefined()

		const stopWithTools = makeLLM()
		stopWithTools.fetchMock.mockResolvedValue(
			jsonResponse({
				choices: [
					{
						finish_reason: 'stop',
						message: {
							tool_calls: [{ id: 'call_1', function: { name: 'greet', arguments: '{}' } }],
						},
					},
				],
			})
		)
		const toolTurn = await stopWithTools.llm.chat({ messages })
		expect(toolTurn.finishReason).toBe('tool_calls')
		expect(toolTurn.message.toolCalls).toEqual([{ id: 'call_1', name: 'greet', arguments: '{}' }])
	})

	it('maps unknown finish reasons to stop', async () => {
		const { llm, fetchMock } = makeLLM()
		fetchMock.mockResolvedValue(jsonResponse(textCompletion('hi', 'weird')))

		const result = await llm.chat({ messages })

		expect(result.finishReason).toBe('stop')
	})

	it('reads reasoning from reasoning_content or reasoning', async () => {
		const first = makeLLM()
		first.fetchMock.mockResolvedValue(
			jsonResponse({
				choices: [{ finish_reason: 'stop', message: { content: 'a', reasoning_content: 't1' } }],
			})
		)
		expect((await first.llm.chat({ messages })).message.reasoning).toBe('t1')

		const second = makeLLM()
		second.fetchMock.mockResolvedValue(
			jsonResponse({
				choices: [{ finish_reason: 'stop', message: { content: 'a', reasoning: 't2' } }],
			})
		)
		expect((await second.llm.chat({ messages })).message.reasoning).toBe('t2')
	})

	it('maps cached and reasoning tokens', async () => {
		const { llm, fetchMock } = makeLLM()
		fetchMock.mockResolvedValue(
			jsonResponse(
				textCompletion('hi', 'stop', {
					prompt_tokens: 20,
					completion_tokens: 10,
					total_tokens: 30,
					prompt_tokens_details: { cached_tokens: 7 },
					completion_tokens_details: { reasoning_tokens: 4 },
				})
			)
		)

		const result = await llm.chat({ messages })

		expect(result.usage).toEqual({
			promptTokens: 20,
			completionTokens: 10,
			totalTokens: 30,
			cachedTokens: 7,
			reasoningTokens: 4,
		})
	})

	it('reads deepseek cache hits', async () => {
		const { llm, fetchMock } = makeLLM()
		fetchMock.mockResolvedValue(
			jsonResponse(
				textCompletion('hi', 'stop', {
					prompt_tokens: 5,
					completion_tokens: 2,
					total_tokens: 7,
					prompt_cache_hit_tokens: 3,
				})
			)
		)

		const result = await llm.chat({ messages })

		expect(result.usage.cachedTokens).toBe(3)
	})

	it('falls back to zero usage when the provider omits it', async () => {
		const { llm, fetchMock } = makeLLM()
		fetchMock.mockResolvedValue(
			jsonResponse({ choices: [{ finish_reason: 'stop', message: { content: 'hi' } }] })
		)

		const result = await llm.chat({ messages })

		expect(result.usage).toEqual({ promptTokens: 0, completionTokens: 0, totalTokens: 0 })
	})

	it('throws INVALID_RESPONSE when the body is not JSON', async () => {
		const { llm, fetchMock } = makeLLM()
		fetchMock.mockResolvedValue(textResponse('not json', 200))

		await expect(llm.chat({ messages })).rejects.toMatchObject({
			code: LLMErrorCode.INVALID_RESPONSE,
		})
	})

	it('throws INVALID_RESPONSE when choices are missing', async () => {
		const { llm, fetchMock } = makeLLM()
		fetchMock.mockResolvedValue(jsonResponse({ foo: 'bar' }))

		await expect(llm.chat({ messages })).rejects.toMatchObject({
			code: LLMErrorCode.INVALID_RESPONSE,
		})
	})
})

describe('http errors', () => {
	it.each([
		[401, LLMErrorCode.AUTH_ERROR],
		[403, LLMErrorCode.AUTH_ERROR],
		[429, LLMErrorCode.RATE_LIMIT],
		[500, LLMErrorCode.SERVER_ERROR],
		[502, LLMErrorCode.SERVER_ERROR],
		[408, LLMErrorCode.NETWORK_ERROR],
		[418, LLMErrorCode.CONFIG_ERROR],
	])('maps status %i to %s', async (status, code) => {
		const { llm, fetchMock } = makeLLM()
		fetchMock.mockResolvedValue(jsonResponse({ error: { message: 'nope' } }, status))

		await expect(llm.chat({ messages })).rejects.toMatchObject({
			code,
			status,
			message: expect.stringContaining('nope'),
		})
	})

	it('classifies context length and content filter details', async () => {
		const context = makeLLM()
		context.fetchMock.mockResolvedValue(
			jsonResponse(
				{ error: { code: 'context_length_exceeded', message: 'maximum context length is 8192' } },
				400
			)
		)
		await expect(context.llm.chat({ messages })).rejects.toMatchObject({
			code: LLMErrorCode.CONTEXT_LENGTH,
		})

		const filter = makeLLM()
		filter.fetchMock.mockResolvedValue(
			jsonResponse({ error: { message: 'Content policy violation' } }, 400)
		)
		await expect(filter.llm.chat({ messages })).rejects.toMatchObject({
			code: LLMErrorCode.CONTENT_FILTER,
		})
	})

	it('parses Retry-After into milliseconds', async () => {
		const { llm, fetchMock } = makeLLM()
		fetchMock.mockResolvedValue(
			jsonResponse({ error: { message: 'slow down' } }, 429, { 'Retry-After': '3' })
		)

		await expect(llm.chat({ messages })).rejects.toMatchObject({
			code: LLMErrorCode.RATE_LIMIT,
			retryAfterMs: 3000,
		})
	})

	it('falls back to statusText when the error body is empty', async () => {
		const { llm, fetchMock } = makeLLM()
		fetchMock.mockResolvedValue(new Response('', { status: 500, statusText: 'Internal Boom' }))

		await expect(llm.chat({ messages })).rejects.toMatchObject({
			code: LLMErrorCode.SERVER_ERROR,
			message: expect.stringContaining('Internal Boom'),
		})
	})
})

describe('abort and network failures', () => {
	it('throws ABORTED without calling fetch when the signal is already aborted', async () => {
		const { llm, fetchMock } = makeLLM()
		const controller = new AbortController()
		controller.abort()

		await expect(llm.chat({ messages, signal: controller.signal })).rejects.toMatchObject({
			code: LLMErrorCode.ABORTED,
		})
		expect(fetchMock).not.toHaveBeenCalled()
	})

	it('maps AbortError from fetch to ABORTED', async () => {
		const { llm, fetchMock } = makeLLM()
		const controller = new AbortController()
		fetchMock.mockImplementation(async () => {
			controller.abort()
			throw abortError()
		})

		await expect(llm.chat({ messages, signal: controller.signal })).rejects.toMatchObject({
			code: LLMErrorCode.ABORTED,
		})
	})

	it('maps AbortError from response.json to ABORTED', async () => {
		const { llm, fetchMock } = makeLLM()
		fetchMock.mockResolvedValue({
			ok: true,
			status: 200,
			statusText: 'OK',
			json: () => Promise.reject(abortError()),
		} as unknown as Response)

		await expect(llm.chat({ messages })).rejects.toMatchObject({
			code: LLMErrorCode.ABORTED,
		})
	})

	it('maps fetch rejections to NETWORK_ERROR', async () => {
		const { llm, fetchMock } = makeLLM()
		fetchMock.mockRejectedValue(new TypeError('ECONNREFUSED'))

		await expect(llm.chat({ messages })).rejects.toMatchObject({
			code: LLMErrorCode.NETWORK_ERROR,
			message: expect.stringContaining('ECONNREFUSED'),
		})
	})

	it('aborts an in-flight request through the external signal', async () => {
		const { llm, fetchMock } = makeLLM()
		const controller = new AbortController()
		fetchMock.mockImplementation(
			(_url, init) =>
				new Promise((_resolve, reject) => {
					init?.signal?.addEventListener('abort', () => reject(abortError()), { once: true })
				})
		)

		const pending = llm.chat({ messages, signal: controller.signal })
		controller.abort()

		await expect(pending).rejects.toMatchObject({ code: LLMErrorCode.ABORTED })
	})
})

describe('request guard', () => {
	it('aborts after idleTimeoutMs without activity', async () => {
		vi.useFakeTimers()
		try {
			const guard = createRequestGuard(undefined, 50)
			expect(guard.signal.aborted).toBe(false)

			await vi.advanceTimersByTimeAsync(60)

			expect(guard.idleTimedOut).toBe(true)
			expect(guard.signal.aborted).toBe(true)
			guard.cleanup()
		} finally {
			vi.useRealTimers()
		}
	})

	it('restarts the idle window on touch', async () => {
		vi.useFakeTimers()
		try {
			const guard = createRequestGuard(undefined, 50)
			await vi.advanceTimersByTimeAsync(40)
			guard.touch()
			await vi.advanceTimersByTimeAsync(40)
			expect(guard.idleTimedOut).toBe(false)

			await vi.advanceTimersByTimeAsync(20)
			expect(guard.idleTimedOut).toBe(true)
			guard.cleanup()
		} finally {
			vi.useRealTimers()
		}
	})
})
