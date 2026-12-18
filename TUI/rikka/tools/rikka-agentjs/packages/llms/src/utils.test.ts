import { describe, expect, it } from 'vitest'
import * as z from 'zod/v4'

import { LLMErrorCode } from './errors'
import {
	modelPatch,
	normalizeBaseURL,
	normalizeModelName,
	zodToToolSchema,
} from './utils'

describe('normalizeBaseURL', () => {
	it('trims whitespace and trailing slashes', () => {
		expect(normalizeBaseURL('  https://api.test/v1/  ')).toBe('https://api.test/v1')
	})

	it('throws CONFIG_ERROR for empty input', () => {
		expect(() => normalizeBaseURL('   ')).toThrowError(
			expect.objectContaining({ code: LLMErrorCode.CONFIG_ERROR })
		)
	})
})

describe('normalizeModelName', () => {
	it.each([
		['gpt-5.2', 'gpt-52'],
		['gpt_5_2', 'gpt52'],
		['GPT-52-2026-01-01', 'gpt-52-2026-01-01'],
		['openai/gpt-5.2-chat', 'gpt-52-chat'],
		['claude_sonnet4_5', 'claudesonnet45'],
	])('%s -> %s', (input, expected) => {
		expect(normalizeModelName(input)).toBe(expected)
	})
})

describe('zodToToolSchema', () => {
	it('projects a zod schema without $schema', () => {
		const schema = zodToToolSchema('greet', {
			description: 'greet someone',
			inputSchema: z.object({ name: z.string(), times: z.number().optional() }),
		})

		expect(schema.name).toBe('greet')
		expect(schema.description).toBe('greet someone')
		expect(schema.parameters).toMatchObject({
			type: 'object',
			properties: { name: { type: 'string' }, times: { type: 'number' } },
			required: ['name'],
		})
		expect(schema.parameters.$schema).toBeUndefined()
	})

	it('wraps unsupported schemas as CONFIG_ERROR', () => {
		expect(() =>
			zodToToolSchema('weird', { description: '', inputSchema: z.date() })
		).toThrowError(expect.objectContaining({ code: LLMErrorCode.CONFIG_ERROR }))
	})
})

describe('modelPatch', () => {
	it('leaves thinking fields to the host', () => {
		const qwen: Record<string, any> = { model: 'qwen3.8-flash', messages: [] }
		const deepseek: Record<string, any> = { model: 'deepseek-v4-flash' }
		modelPatch(qwen, 'https://dashscope.aliyuncs.com/compatible-mode/v1')
		modelPatch(deepseek, 'https://api.deepseek.com')
		expect(qwen.enable_thinking).toBeUndefined()
		expect(qwen.reasoning_effort).toBeUndefined()
		expect(deepseek.thinking).toBeUndefined()
		expect(deepseek.reasoning_effort).toBeUndefined()
	})

	it('removes named tool choice for deepseek', () => {
		const body: Record<string, any> = {
			model: 'deepseek-v4-flash',
			tool_choice: { type: 'function', function: { name: 'run_code' } },
		}
		modelPatch(body, 'https://api.deepseek.com')
		expect(body.tool_choice).toBeUndefined()
	})

	it('converts claude tool_choice without disabling thinking', () => {
		const required: Record<string, any> = { model: 'claude-sonnet-4-5', tool_choice: 'required' }
		const named: Record<string, any> = {
			model: 'claude-sonnet-4-5',
			tool_choice: { type: 'function', function: { name: 'run_code' } },
		}
		modelPatch(required, 'https://api.anthropic.com/v1')
		modelPatch(named, 'https://api.anthropic.com/v1')
		expect(required.thinking).toBeUndefined()
		expect(required.tool_choice).toEqual({ type: 'any' })
		expect(named.tool_choice).toEqual({ type: 'tool', name: 'run_code' })
	})

	it('removes tool choice for claude fable and mythos', () => {
		const body: Record<string, any> = {
			model: 'claude-fable-5',
			tool_choice: { type: 'function', function: { name: 'run_code' } },
		}
		modelPatch(body, 'https://api.anthropic.com/v1')
		expect(body.tool_choice).toBeUndefined()
	})

	it('downgrades named tool choice for kimi-k3', () => {
		const body: Record<string, any> = {
			model: 'kimi-k3',
			parallel_tool_calls: false,
			tool_choice: { type: 'function', function: { name: 'run_code' } },
		}
		modelPatch(body, 'https://api.moonshot.cn/v1')
		expect(body.tool_choice).toBe('required')
		expect(body.parallel_tool_calls).toBeUndefined()
	})

	it('removes parallel_tool_calls for minimax without disabling thinking', () => {
		const body: Record<string, any> = { model: 'minimax-m3', parallel_tool_calls: false }
		modelPatch(body, 'https://api.minimax.chat/v1')
		expect(body.thinking).toBeUndefined()
		expect(body.parallel_tool_calls).toBeUndefined()
	})

	it('leaves openrouter reasoning fields to the host', () => {
		const body: Record<string, any> = { model: 'openai/gpt-5' }
		modelPatch(body, 'https://openrouter.ai/api/v1')
		expect(body.reasoning).toBeUndefined()
		expect(body.reasoning_effort).toBeUndefined()
	})
})
