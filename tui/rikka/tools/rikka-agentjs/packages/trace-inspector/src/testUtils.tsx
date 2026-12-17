/**
 * 测试专用：带工具与轨迹的 Agent、挂载工具
 */
import { Agent, tool } from '@rikka-agentjs/agent'
import { act, type ReactElement } from 'react'
import { createRoot } from 'react-dom/client'
import * as z from 'zod/v4'

;(globalThis as any).IS_REACT_ACT_ENVIRONMENT = true

const CAPABILITIES = {
	tools: true,
	streaming: false,
	reasoning: true,
	namedToolChoice: true,
	contextWindow: 8192,
	vision: false,
}

const echo = tool({
	description: 'Echo text',
	inputSchema: z.object({ text: z.string() }),
	execute: async ({ text }) => ({ content: `echo:${text}` }),
})

export function createTraceAgent(
	options: { captureRaw?: boolean; fail?: boolean; hang?: boolean } = {}
): Agent {
	let calls = 0
	const fetchMock = async (_input: RequestInfo | URL, init?: RequestInit) => {
		calls += 1
		if (options.hang) {
			return new Promise<Response>((_resolve, reject) => {
				init?.signal?.addEventListener('abort', () => {
					const error = new Error('aborted')
					error.name = 'AbortError'
					reject(error)
				})
			})
		}
		if (options.fail) {
			return new Response(JSON.stringify({ error: { message: 'boom' } }), {
				status: 500,
				headers: { 'Content-Type': 'application/json' },
			})
		}
		const body =
			calls === 1
				? {
						choices: [
							{
								finish_reason: 'tool_calls',
								message: {
									content: null,
									tool_calls: [
										{
											id: 'c1',
											type: 'function',
											function: { name: 'echo', arguments: '{"text":"hi"}' },
										},
									],
								},
							},
						],
						usage: { prompt_tokens: 10, completion_tokens: 5, total_tokens: 15 },
					}
				: {
						choices: [{ finish_reason: 'stop', message: { content: 'done' } }],
						usage: { prompt_tokens: 12, completion_tokens: 3, total_tokens: 15 },
					}
		return new Response(JSON.stringify(body), {
			status: 200,
			headers: { 'Content-Type': 'application/json' },
		})
	}

	return new Agent({
		llm: {
			baseURL: 'https://api.test/v1',
			model: 'test-model',
			customFetch: fetchMock as typeof fetch,
			capabilities: { ...CAPABILITIES },
			retry: { maxRetries: 0, baseDelayMs: 1, maxDelayMs: 2 },
		},
		stream: false,
		systemPrompt: 'BASE PROMPT',
		tools: { echo },
		trace: { captureRaw: options.captureRaw ?? false },
	})
}

export async function mount(node: ReactElement) {
	const container = document.createElement('div')
	document.body.append(container)
	const root = createRoot(container)
	await act(async () => {
		root.render(node)
	})
	return {
		container,
		unmount: async () => {
			await act(async () => {
				root.unmount()
			})
			container.remove()
		},
	}
}
