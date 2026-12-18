import { afterEach, describe, expect, it, vi } from 'vitest'

import { LLMErrorCode } from './errors'
import { LLM, type RetryInfo, resolveLLMConfig } from './llm'
import {
	SSE_DONE,
	abortError,
	createFetchMock,
	jsonResponse,
	sseData,
	sseResponse,
} from './testing/mock'
import type { LLMConfig } from './types'

const messages = [{ role: 'user' as const, content: 'hello' }]

function textBody(content = 'hi') {
	return {
		choices: [{ finish_reason: 'stop', message: { content } }],
		usage: { prompt_tokens: 1, completion_tokens: 1, total_tokens: 2 },
	}
}

function makeLLM(overrides: Partial<LLMConfig> = {}) {
	const fetchMock = createFetchMock()
	const llm = new LLM({
		baseURL: 'http://test.local/v1',
		model: 'test-model',
		customFetch: fetchMock,
		retry: { maxRetries: 2, baseDelayMs: 5, maxDelayMs: 20 },
		...overrides,
	})
	return { llm, fetchMock }
}

afterEach(() => {
	vi.restoreAllMocks()
	vi.useRealTimers()
})

describe('retry', () => {
	it('returns immediately on first success', async () => {
		const { llm, fetchMock } = makeLLM()
		fetchMock.mockResolvedValue(jsonResponse(textBody()))
		const listener = vi.fn()
		llm.onRetry(listener)

		await expect(llm.chat({ messages })).resolves.toMatchObject({
			message: { content: 'hi' },
		})
		expect(fetchMock).toHaveBeenCalledOnce()
		expect(listener).not.toHaveBeenCalled()
	})

	it('retries retryable errors up to maxRetries and throws the last error', async () => {
		const { llm, fetchMock } = makeLLM()
		fetchMock.mockResolvedValue(jsonResponse({ error: { message: 'boom' } }, 500))

		await expect(llm.chat({ messages })).rejects.toMatchObject({
			code: LLMErrorCode.SERVER_ERROR,
		})
		expect(fetchMock).toHaveBeenCalledTimes(3)
	})

	it('succeeds on retry after a transient failure', async () => {
		const { llm, fetchMock } = makeLLM()
		fetchMock
			.mockResolvedValueOnce(jsonResponse({ error: { message: 'slow down' } }, 429))
			.mockResolvedValueOnce(jsonResponse(textBody()))

		await expect(llm.chat({ messages })).resolves.toMatchObject({
			message: { content: 'hi' },
		})
		expect(fetchMock).toHaveBeenCalledTimes(2)
	})

	it('emits retry events with exponential delay', async () => {
		vi.spyOn(Math, 'random').mockReturnValue(0.5)
		const { llm, fetchMock } = makeLLM({
			retry: { maxRetries: 2, baseDelayMs: 10, maxDelayMs: 100 },
		})
		fetchMock
			.mockResolvedValueOnce(jsonResponse({ error: { message: 'first' } }, 500))
			.mockResolvedValueOnce(jsonResponse({ error: { message: 'second' } }, 502))
			.mockResolvedValueOnce(jsonResponse(textBody()))
		const events: RetryInfo[] = []
		llm.onRetry((info) => events.push(info))

		await llm.chat({ messages })

		expect(events.map((event) => event.delayMs)).toEqual([10, 20])
		expect(events.map((event) => event.attempt)).toEqual([1, 2])
		expect(events.every((event) => event.maxAttempts === 2)).toBe(true)
		expect(events[0].error).toMatchObject({ code: LLMErrorCode.SERVER_ERROR })
	})

	it('uses Retry-After when enabled', async () => {
		const { llm, fetchMock } = makeLLM({
			retry: {
				maxRetries: 1,
				baseDelayMs: 1000,
				maxDelayMs: 5000,
				respectRetryAfter: true,
			},
		})
		fetchMock
			.mockResolvedValueOnce(
				jsonResponse({ error: { message: 'slow' } }, 429, { 'Retry-After': '0.01' })
			)
			.mockResolvedValueOnce(jsonResponse(textBody()))
		const events: RetryInfo[] = []
		llm.onRetry((info) => events.push(info))

		await llm.chat({ messages })

		expect(events[0].delayMs).toBe(10)
	})

	it('ignores Retry-After when disabled', async () => {
		vi.spyOn(Math, 'random').mockReturnValue(0.5)
		const { llm, fetchMock } = makeLLM({
			retry: {
				maxRetries: 1,
				baseDelayMs: 10,
				maxDelayMs: 20,
				respectRetryAfter: false,
			},
		})
		fetchMock
			.mockResolvedValueOnce(
				jsonResponse({ error: { message: 'slow' } }, 429, { 'Retry-After': '5' })
			)
			.mockResolvedValueOnce(jsonResponse(textBody()))
		const events: RetryInfo[] = []
		llm.onRetry((info) => events.push(info))

		await llm.chat({ messages })

		expect(events[0].delayMs).toBe(10)
	})

	it('keeps jittered backoff within maxDelayMs', async () => {
		vi.spyOn(Math, 'random').mockReturnValue(1)
		const { llm, fetchMock } = makeLLM({
			retry: { maxRetries: 1, baseDelayMs: 100, maxDelayMs: 100 },
		})
		fetchMock.mockResolvedValue(jsonResponse({ error: { message: 'boom' } }, 500))
		const events: RetryInfo[] = []
		llm.onRetry((info) => events.push(info))

		await expect(llm.chat({ messages })).rejects.toMatchObject({ code: LLMErrorCode.SERVER_ERROR })

		expect(events[0].delayMs).toBeLessThanOrEqual(100)
	})

	it.each([
		[401, LLMErrorCode.AUTH_ERROR],
		[400, LLMErrorCode.CONFIG_ERROR],
	])('does not retry status %i', async (status, code) => {
		const { llm, fetchMock } = makeLLM()
		fetchMock.mockResolvedValue(jsonResponse({ error: { message: 'no' } }, status))

		await expect(llm.chat({ messages })).rejects.toMatchObject({ code })
		expect(fetchMock).toHaveBeenCalledOnce()
	})

	it('does not retry context length failures', async () => {
		const { llm, fetchMock } = makeLLM()
		fetchMock.mockResolvedValue(
			jsonResponse({ error: { message: 'context length exceeded' } }, 400)
		)

		await expect(llm.chat({ messages })).rejects.toMatchObject({
			code: LLMErrorCode.CONTEXT_LENGTH,
		})
		expect(fetchMock).toHaveBeenCalledOnce()
	})

	it('aborts immediately during retry backoff', async () => {
		const controller = new AbortController()
		const { llm, fetchMock } = makeLLM({
			retry: { maxRetries: 3, baseDelayMs: 60_000, maxDelayMs: 60_000 },
		})
		fetchMock.mockResolvedValue(jsonResponse({ error: { message: 'boom' } }, 500))
		llm.onRetry(() => controller.abort())

		await expect(llm.chat({ messages, signal: controller.signal })).rejects.toMatchObject({
			code: LLMErrorCode.ABORTED,
		})
		expect(fetchMock).toHaveBeenCalledOnce()
	})

	it('supports unsubscribing retry listeners', async () => {
		const { llm, fetchMock } = makeLLM()
		fetchMock.mockResolvedValue(jsonResponse({ error: { message: 'boom' } }, 500))
		const listener = vi.fn()
		const unsubscribe = llm.onRetry(listener)
		unsubscribe()

		await expect(llm.chat({ messages })).rejects.toBeDefined()
		expect(listener).not.toHaveBeenCalled()
	})

	it('retries a stream only before any visible output', async () => {
		const { llm, fetchMock } = makeLLM()
		fetchMock
			.mockResolvedValueOnce(sseResponse(['data: not-json\n\n', SSE_DONE]))
			.mockResolvedValueOnce(
				sseResponse([
					sseData({ choices: [{ index: 0, delta: { content: 'ok' } }] }),
					sseData({ choices: [{ index: 0, delta: {}, finish_reason: 'stop' }] }),
					SSE_DONE,
				])
			)

		const result = await llm.stream({ messages })

		expect(result.message.content).toBe('ok')
		expect(fetchMock).toHaveBeenCalledTimes(2)
	})

	it('does not retry a stream after a text delta', async () => {
		const { llm, fetchMock } = makeLLM()
		fetchMock.mockResolvedValue(
			sseResponse([
				sseData({ choices: [{ index: 0, delta: { content: 'partial' } }] }),
				'data: not-json\n\n',
			])
		)

		await expect(llm.stream({ messages })).rejects.toMatchObject({
			code: LLMErrorCode.STREAM_ERROR,
		})
		expect(fetchMock).toHaveBeenCalledOnce()
	})
})

describe('idle timeout', () => {
	it('fails with NETWORK_ERROR and skips auto retry when the model stays silent', async () => {
		vi.useFakeTimers()
		const { llm, fetchMock } = makeLLM({
			idleTimeoutMs: 1000,
		})
		fetchMock.mockImplementation(
			(_url, init) =>
				new Promise((_resolve, reject) => {
					init?.signal?.addEventListener('abort', () => reject(abortError()), { once: true })
				})
		)

		const pending = llm.chat({ messages })
		const assertion = expect(pending).rejects.toMatchObject({
			code: LLMErrorCode.NETWORK_ERROR,
			retryable: true,
			message: expect.stringContaining('idle timeout'),
		})

		await vi.advanceTimersByTimeAsync(1000)
		await assertion
		expect(fetchMock).toHaveBeenCalledOnce()
	})
})

describe('reconfigure', () => {
	it('只改传入字段，保留密钥、transport 与重试配置', async () => {
		const { llm, fetchMock } = makeLLM({
			apiKey: 'sk-1',
			headers: { 'x-test': '1' },
			idleTimeoutMs: 1234,
		})
		const capabilities = {
			tools: true,
			streaming: true,
			reasoning: false,
			namedToolChoice: false,
			contextWindow: 4096,
			vision: false,
		}

		llm.reconfigure({ model: 'next-model', capabilities, retry: { maxRetries: 0 } })

		expect(llm.config.model).toBe('next-model')
		expect(llm.config.capabilities).toEqual(capabilities)
		expect(llm.config.retry).toEqual({
			maxRetries: 0,
			baseDelayMs: 5,
			maxDelayMs: 20,
			respectRetryAfter: true,
		})
		expect(llm.config.apiKey).toBe('sk-1')
		expect(llm.config.baseURL).toBe('http://test.local/v1')
		expect(llm.config.headers).toEqual({ 'x-test': '1' })
		expect(llm.config.idleTimeoutMs).toBe(1234)

		fetchMock.mockResolvedValue(jsonResponse(textBody()))
		await llm.chat({ messages })
		expect(fetchMock).toHaveBeenCalledOnce()
	})

	it('非法能力位抛错且不改变当前配置', () => {
		const { llm } = makeLLM()
		const capabilities = {
			tools: true,
			streaming: true,
			reasoning: false,
			namedToolChoice: true,
			contextWindow: 0,
			vision: false,
		}

		expect(() => llm.reconfigure({ capabilities })).toThrowError(
			expect.objectContaining({ code: LLMErrorCode.CONFIG_ERROR })
		)
		expect(llm.config.capabilities).toBeUndefined()
	})
})

describe('config resolution', () => {
	it('fills defaults', () => {
		const config = resolveLLMConfig({ baseURL: 'http://test.local/v1', model: '  m  ' })

		expect(config.model).toBe('m')
		expect(config.apiKey).toBe('')
		expect(config.idleTimeoutMs).toBe(300_000)
		expect(config.retry).toEqual({
			maxRetries: 2,
			baseDelayMs: 500,
			maxDelayMs: 8000,
			respectRetryAfter: true,
		})
	})

	it('keeps a custom fetch function as-is', () => {
		const customFetch = createFetchMock()
		const config = resolveLLMConfig({
			baseURL: 'http://test.local/v1',
			model: 'm',
			customFetch,
		})
		expect(config.fetch).toBe(customFetch)
	})

	it('exposes capabilities from the LLM instance', () => {
		const capabilities = {
			tools: true,
			streaming: true,
			reasoning: false,
			namedToolChoice: false,
			contextWindow: 8192,
			vision: false,
		}
		const llm = new LLM({ baseURL: 'http://test.local/v1', model: 'm', capabilities })
		expect(llm.config.model).toBe('m')
		expect(llm.config.capabilities).toEqual(capabilities)
		expect(llm.config.capabilities).not.toBe(capabilities)
	})

	it.each([
		['empty model', { model: '   ' }],
		['zero idle timeout', { idleTimeoutMs: 0 }],
		['negative idle timeout', { idleTimeoutMs: -1 }],
		['negative maxRetries', { retry: { maxRetries: -1 } }],
		['zero base delay', { retry: { baseDelayMs: 0 } }],
		['base delay above max', { retry: { baseDelayMs: 100, maxDelayMs: 10 } }],
		['zero context window', { capabilities: { tools: true, streaming: true, reasoning: false, namedToolChoice: true, contextWindow: 0, vision: false } }],
	])('rejects %s with CONFIG_ERROR', (_label, overrides) => {
		expect(() =>
			resolveLLMConfig({
				baseURL: 'http://test.local/v1',
				model: 'm',
				...overrides,
			})
		).toThrowError(expect.objectContaining({ code: LLMErrorCode.CONFIG_ERROR }))
	})
})
