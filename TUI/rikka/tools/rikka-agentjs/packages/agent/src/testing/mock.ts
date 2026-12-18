/**
 * agent 测试工具：可编排响应的假 LLM 与 SSE 构造
 */
import { LLM, type LLMConfig } from '@rikka-agentjs/llms'
import type { Mock } from 'vitest'
import { vi } from 'vitest'

export type FetchMock = Mock<typeof fetch>

export interface FakeToolCall {
	id?: string
	name: string
	arguments: string
}

export interface FakeReply {
	content?: string | null
	toolCalls?: FakeToolCall[]
	reasoning?: string
	finishReason?: 'stop' | 'tool_calls' | 'length' | 'content_filter'
	status?: number
	error?: string
	sse?: string[]
}

export interface TestLLM {
	llm: LLM
	fetchMock: FetchMock
	bodies: Record<string, any>[]
}

export const DEFAULT_CAPABILITIES = {
	tools: true,
	streaming: false,
	reasoning: false,
	namedToolChoice: true,
	contextWindow: 8192,
	vision: false,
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

export function sseData(data: unknown): string {
	return `data: ${typeof data === 'string' ? data : JSON.stringify(data)}\n\n`
}

export const SSE_DONE = 'data: [DONE]\n\n'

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

export function replyBody(reply: FakeReply): unknown {
	const toolCalls = reply.toolCalls?.map((call, index) => ({
		id: call.id ?? `call_${index + 1}`,
		type: 'function',
		function: { name: call.name, arguments: call.arguments },
	}))
	return {
		choices: [
			{
				finish_reason: reply.finishReason ?? (toolCalls?.length ? 'tool_calls' : 'stop'),
				message: {
					content: reply.content ?? null,
					...(toolCalls?.length ? { tool_calls: toolCalls } : {}),
					...(reply.reasoning ? { reasoning_content: reply.reasoning } : {}),
				},
			},
		],
		usage: { prompt_tokens: 1, completion_tokens: 1, total_tokens: 2 },
	}
}

export function callTool(name: string, args: unknown, id?: string): FakeToolCall {
	return { ...(id ? { id } : {}), name, arguments: JSON.stringify(args) }
}

/** 出错时直接抛出，确保测试不会静默多调一次模型 */
export function createTestLLM(replies: FakeReply[], overrides: Partial<LLMConfig> = {}): TestLLM {
	const fetchMock = vi.fn<typeof fetch>()
	const bodies: Record<string, any>[] = []

	fetchMock.mockImplementation(async (_url, init) => {
		const rawBody = init?.body
		const body = JSON.parse(
			typeof rawBody === 'string' ? rawBody : '{}'
		) as Record<string, any>
		bodies.push(body)
		const reply = replies.shift()
		if (!reply) throw new Error('Unexpected LLM request')
		if (reply.status && reply.status >= 400) {
			return jsonResponse({ error: { message: reply.error ?? 'request failed' } }, reply.status)
		}
		if (reply.sse) return sseResponse(reply.sse)
		return jsonResponse(replyBody(reply))
	})

	const llm = new LLM({
		baseURL: 'http://test.local/v1',
		model: 'test-model',
		customFetch: fetchMock,
		capabilities: { ...DEFAULT_CAPABILITIES },
		retry: { maxRetries: 0, baseDelayMs: 1, maxDelayMs: 2 },
		...overrides,
	})

	return { llm, fetchMock, bodies }
}
