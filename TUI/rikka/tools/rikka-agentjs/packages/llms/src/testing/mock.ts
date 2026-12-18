/**
 * llms 测试共用工具：mock fetch、响应构造与 SSE 分片
 */
import { vi } from 'vitest'

import type { FetchMock } from './types'

export function createFetchMock(): FetchMock {
	return vi.fn<typeof fetch>()
}

export function getSentInit(fetchMock: FetchMock, index = 0): RequestInit {
	return fetchMock.mock.calls[index][1] ?? {}
}

export function getSentBody(fetchMock: FetchMock, index = 0): Record<string, unknown> {
	const init = getSentInit(fetchMock, index)
	return JSON.parse(init.body as string)
}

export function jsonResponse(
	body: unknown,
	status = 200,
	headers: Record<string, string> = {}
): Response {
	return new Response(JSON.stringify(body), {
		status,
		headers: { 'Content-Type': 'application/json', ...headers },
	})
}

export function textResponse(text: string, status: number, statusText = ''): Response {
	return new Response(text, { status, statusText })
}

export function sseResponse(chunks: string[]): Response {
	const encoder = new TextEncoder()
	const body = new ReadableStream<Uint8Array>({
		start(controller) {
			for (const chunk of chunks) controller.enqueue(encoder.encode(chunk))
			controller.close()
		},
	})
	return new Response(body, {
		status: 200,
		headers: { 'Content-Type': 'text/event-stream' },
	})
}

/** 只下发给定分片、不关闭的 SSE 流，用于空闲超时与中止测试 */
export function hangingSseResponse(chunks: string[], onCancel?: () => void): Response {
	const encoder = new TextEncoder()
	const body = new ReadableStream<Uint8Array>({
		start(controller) {
			for (const chunk of chunks) controller.enqueue(encoder.encode(chunk))
		},
		cancel() {
			onCancel?.()
		},
	})
	return new Response(body, {
		status: 200,
		headers: { 'Content-Type': 'text/event-stream' },
	})
}

export function sseData(data: unknown): string {
	return `data: ${typeof data === 'string' ? data : JSON.stringify(data)}\n\n`
}

export const SSE_DONE = 'data: [DONE]\n\n'

export function abortError(): Error {
	const error = new Error('aborted')
	error.name = 'AbortError'
	return error
}
