/**
 * Live 兼容测试 — 命中真实 provider API
 *
 * 目的：验证请求格式与模型家族补丁在真实模型上可用，不做正确性或质量评估
 * 工具调用使用 `toolChoice: { name: 'echo' }` 强制，仅断言模型确实调用了工具
 * 每个 provider 额外跑一次流式文本，确认 SSE 解析与增量事件可用
 *
 * 本文件按 `*.live.test.ts` 约定排除在 `npm test` 之外，只通过 `npm run test:live` 运行
 * 缺少对应 `TESTING_*_KEY` 时 skip 而非失败，key 放在仓库根 `.env`
 *
 *   TESTING_OPENROUTER_KEY=...
 *   TESTING_DEEPSEEK_KEY=...
 *   TESTING_ALIYUN_KEY=...
 */
import { config as dotenvConfig } from 'dotenv'
import { dirname, resolve } from 'path'
import { fileURLToPath } from 'url'
import { describe, expect, it } from 'vitest'
import * as z from 'zod/v4'

import { LLM } from './llm'
import type { Message, StreamEvent } from './types'
import { zodToToolSchema } from './utils'

const __dirname = dirname(fileURLToPath(import.meta.url))
dotenvConfig({ path: resolve(__dirname, '../../../.env'), quiet: true })

const TEST_TIMEOUT = 30_000

const MODEL_GROUPS: Record<string, string[]> = {
	Qwen: [
		'qwen3.8-max',
		'qwen3.8-flash',
		'qwen3.8-27b',
		'qwen3.7-flash',
		'qwen3.7-max',
		'qwen3.7-plus',
		'qwen3.6-max',
		'qwen3.6-plus',
		'qwen3.6-flash',
		'qwen3.5-plus',
		'qwen3.5-flash',
		'qwen3-max',
	],
	OpenAI: [
		'gpt-6-astra',
		'gpt-5.6-sol',
		'gpt-5.6-terra',
		'gpt-5.6-luna',
		'gpt-5.5',
		'gpt-5.4',
		'gpt-5.4-mini',
		'gpt-5.4-nano',
		'gpt-5.2',
		'gpt-5.1',
		'gpt-5',
		'gpt-5-mini',
		'gpt-4.1',
		'gpt-4.1-mini',
	],
	DeepSeek: ['deepseek-v4-flash-vision-exp', 'deepseek-v4-pro', 'deepseek-v4-flash', 'deepseek-3.2'],
	Google: [
		'gemini-3.8-flash',
		'gemini-3.7-flash',
		'gemini-3.6-flash',
		'gemini-3.5-flash-lite',
		'gemini-3.5-flash',
		'gemini-3.1-pro',
		'gemini-3.1-flash-lite',
		'gemini-2.5-pro',
		'gemini-2.5-flash',
	],
	Anthropic: [
		'claude-fable-5-1',
		'claude-opus-5',
		'claude-sonnet-5',
		'claude-fable-5',
		'claude-opus-4-8',
		'claude-opus-4-7',
		'claude-opus-4-6',
		'claude-opus-4-5',
		'claude-sonnet-4-5',
		'claude-haiku-4-5',
	],
	MiniMax: ['MiniMax-M2.7', 'MiniMax-M2.5'],
	xAI: ['grok-4.6', 'grok-4.5', 'grok-4.3', 'grok-build-0.1'],
	Tencent: ['hy4-preview', 'hy3'],
	MoonshotAI: ['kimi-k3', 'kimi-k2.7-code', 'kimi-k2.6', 'kimi-k2.5'],
	'Z.AI': ['glm-5.3-flash', 'glm-5.3', 'glm-5.2', 'glm-5.1', 'glm-5', 'glm-4.7'],
}

const OPENROUTER_VENDOR_SLUG: Record<string, string> = {
	Qwen: 'qwen',
	OpenAI: 'openai',
	DeepSeek: 'deepseek',
	Google: 'google',
	Anthropic: 'anthropic',
	MiniMax: 'minimax',
	xAI: 'x-ai',
	Tencent: 'tencent',
	MoonshotAI: 'moonshotai',
	'Z.AI': 'z-ai',
}

const OPENROUTER_ID_OVERRIDES: Record<string, string> = {
	'qwen3.8-max': 'qwen/qwen3.8-max-0902',
	'qwen3.6-max': 'qwen/qwen3.6-max-preview',
	'qwen3.5-plus': 'qwen/qwen3.5-plus-20260420',
	'qwen3.5-flash': 'qwen/qwen3.5-flash-02-23',
	'deepseek-v4-pro': 'deepseek/deepseek-v4-pro-0813',
	'deepseek-v4-flash': 'deepseek/deepseek-v4-flash-0731',
	'deepseek-3.2': 'deepseek/deepseek-v3.2',
	'gemini-3.1-pro': 'google/gemini-3.1-pro-preview',
	'claude-fable-5-1': 'anthropic/claude-fable-5.1',
	'claude-opus-4-8': 'anthropic/claude-opus-4.8',
	'claude-opus-4-7': 'anthropic/claude-opus-4.7',
	'claude-opus-4-6': 'anthropic/claude-opus-4.6',
	'claude-opus-4-5': 'anthropic/claude-opus-4.5',
	'claude-sonnet-4-5': 'anthropic/claude-sonnet-4.5',
	'claude-haiku-4-5': 'anthropic/claude-haiku-4.5',
}

function toOpenRouterModelId(brand: string, model: string): string {
	if (model in OPENROUTER_ID_OVERRIDES) return OPENROUTER_ID_OVERRIDES[model]
	const slug = OPENROUTER_VENDOR_SLUG[brand]
	if (!slug) throw new Error(`No OpenRouter vendor slug mapped for brand "${brand}"`)
	return `${slug}/${model.toLowerCase()}`
}

const PROVIDERS = {
	openrouter: {
		baseURL: 'https://openrouter.ai/api/v1',
		apiKey: process.env.TESTING_OPENROUTER_KEY,
	},
	aliyun: {
		baseURL: 'https://dashscope.aliyuncs.com/compatible-mode/v1',
		apiKey: process.env.TESTING_ALIYUN_KEY,
	},
	deepseek: {
		baseURL: 'https://api.deepseek.com',
		apiKey: process.env.TESTING_DEEPSEEK_KEY,
	},
} as const

const ECHO_TOOL = {
	description: 'Echo back the given message in uppercase.',
	inputSchema: z.object({ message: z.string() }),
}

const PROMPT: Message[] = [
	{
		role: 'user',
		content: 'Call the "echo" tool with message set to "ping". You must call the tool.',
	},
]

async function expectEchoToolCall(baseURL: string, apiKey: string, model: string) {
	const llm = new LLM({ baseURL, apiKey, model, retry: { maxRetries: 1 } })
	const result = await llm.chat({
		messages: PROMPT,
		tools: [zodToToolSchema('echo', ECHO_TOOL)],
		toolChoice: { name: 'echo' },
	})
	expect(result.message.toolCalls?.[0]?.name).toBe('echo')
}

async function expectStreamingText(baseURL: string, apiKey: string, model: string) {
	const llm = new LLM({ baseURL, apiKey, model, retry: { maxRetries: 1 } })
	const events: StreamEvent[] = []
	const result = await llm.stream({
		messages: [{ role: 'user', content: 'Reply with the single word: pong' }],
		onEvent: (event) => events.push(event),
	})
	expect(events.some((event) => event.type === 'text-delta')).toBe(true)
	expect(result.message.content?.length).toBeGreaterThan(0)
}

async function expectReasoningChat(
	baseURL: string,
	apiKey: string,
	model: string,
	reasoning: string
) {
	const llm = new LLM({ baseURL, apiKey, model, reasoning, retry: { maxRetries: 1 } })
	const result = await llm.chat({
		messages: [{ role: 'user', content: 'Reply with the single word: pong' }],
	})
	expect(result.message.content?.length).toBeGreaterThan(0)
}

describe.concurrent('OpenRouter — all listed models', () => {
	const { baseURL, apiKey } = PROVIDERS.openrouter

	for (const [brand, models] of Object.entries(MODEL_GROUPS)) {
		for (const model of models) {
			const id = toOpenRouterModelId(brand, model)
			it.skipIf(!apiKey)(
				id,
				async () => {
					await expectEchoToolCall(baseURL, apiKey!, id)
				},
				TEST_TIMEOUT
			)
		}
	}

	it.skipIf(!apiKey)(
		'streams text',
		async () => {
			await expectStreamingText(baseURL, apiKey!, 'qwen/qwen3.8-flash')
		},
		TEST_TIMEOUT
	)

	it.skipIf(!apiKey)(
		'applies reasoning levels',
		async () => {
			await expectReasoningChat(baseURL, apiKey!, 'qwen/qwen3.8-flash', 'none')
			await expectReasoningChat(baseURL, apiKey!, 'qwen/qwen3.8-flash', 'high')
		},
		TEST_TIMEOUT
	)
})

const ALIYUN_ID_OVERRIDES: Record<string, string> = {
	'qwen3.8-max': 'qwen3.8-max-0902',
	'qwen3.6-max': 'qwen3.6-max-preview',
}

describe.concurrent('Aliyun DashScope — Qwen native', () => {
	const { baseURL, apiKey } = PROVIDERS.aliyun

	for (const model of MODEL_GROUPS.Qwen) {
		const id = ALIYUN_ID_OVERRIDES[model] ?? model
		it.skipIf(!apiKey)(
			id,
			async () => {
				await expectEchoToolCall(baseURL, apiKey!, id)
			},
			TEST_TIMEOUT
		)
	}

	it.skipIf(!apiKey)(
		'streams text',
		async () => {
			await expectStreamingText(baseURL, apiKey!, 'qwen3.8-flash')
		},
		TEST_TIMEOUT
	)

	it.skipIf(!apiKey)(
		'applies reasoning levels',
		async () => {
			await expectReasoningChat(baseURL, apiKey!, 'qwen3.8-flash', 'none')
			await expectReasoningChat(baseURL, apiKey!, 'qwen3.8-flash', 'low')
		},
		TEST_TIMEOUT
	)
})

describe.concurrent('DeepSeek — native', () => {
	const { baseURL, apiKey } = PROVIDERS.deepseek
	const nativeModels = MODEL_GROUPS.DeepSeek.filter((model) => model !== 'deepseek-3.2')

	for (const model of nativeModels) {
		it.skipIf(!apiKey)(
			model,
			async () => {
				await expectEchoToolCall(baseURL, apiKey!, model)
			},
			TEST_TIMEOUT
		)
	}

	it.skipIf(!apiKey)(
		'streams text',
		async () => {
			await expectStreamingText(baseURL, apiKey!, 'deepseek-v4-flash')
		},
		TEST_TIMEOUT
	)

	it.skipIf(!apiKey)(
		'applies reasoning levels',
		async () => {
			await expectReasoningChat(baseURL, apiKey!, 'deepseek-v4-flash', 'none')
			await expectReasoningChat(baseURL, apiKey!, 'deepseek-v4-flash', 'low')
		},
		TEST_TIMEOUT
	)
})
