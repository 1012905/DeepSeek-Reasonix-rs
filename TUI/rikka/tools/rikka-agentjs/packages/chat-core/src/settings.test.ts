import type { AgentModelInfo } from '@rikka-agentjs/agent'
import { describe, expect, it } from 'vitest'

import {
	DEFAULT_CONTEXT_WINDOW,
	settingsFromModel,
	settingsToCapabilities,
	settingsToGeneration,
	settingsToLLM,
	settingsView,
	transportChanged,
	validateSettings,
} from './settings'
import type { ChatSettings } from './types'

const model: AgentModelInfo = {
	model: 'gpt-x',
	baseURL: 'https://api.example.com/v1',
	hasApiKey: true,
	reasoning: 'low',
	capabilities: {
		tools: true,
		streaming: true,
		reasoning: true,
		namedToolChoice: true,
		contextWindow: 8000,
		vision: true,
	},
	generation: { temperature: 0.5, maxTokens: 100 },
}

function settings(patch: Partial<ChatSettings> = {}): ChatSettings {
	return { ...settingsFromModel(model), ...patch }
}

describe('settingsFromModel', () => {
	it('回显模型名、地址、能力与生成参数', () => {
		expect(settingsFromModel(model)).toEqual({
			baseURL: 'https://api.example.com/v1',
			model: 'gpt-x',
			reasoning: 'low',
			contextWindow: 8000,
			maxTokens: 100,
			temperature: 0.5,
			tools: true,
			streaming: true,
			vision: true,
			reasoningSupported: true,
			namedToolChoice: true,
			replayReasoning: false,
		})
	})

	it('模型缺失时给出可编辑默认值', () => {
		expect(settingsFromModel(null)).toEqual({
			baseURL: '',
			model: '',
			reasoning: '',
			contextWindow: DEFAULT_CONTEXT_WINDOW,
			tools: true,
			streaming: true,
			vision: false,
			reasoningSupported: false,
			namedToolChoice: true,
			replayReasoning: false,
		})
	})
})

describe('validateSettings', () => {
	it('合法设置通过', () => {
		expect(validateSettings(settings())).toBeNull()
	})

	it('地址必须是 http(s)', () => {
		expect(validateSettings(settings({ baseURL: 'api.example.com' }))).toEqual({
			field: 'baseURL',
			code: 'baseURL-invalid',
		})
		expect(validateSettings(settings({ baseURL: 'ftp://api.example.com' }))).toEqual({
			field: 'baseURL',
			code: 'baseURL-invalid',
		})
	})

	it('模型名不能为空', () => {
		expect(validateSettings(settings({ model: '  ' }))).toEqual({
			field: 'model',
			code: 'model-required',
		})
	})

	it('上下文窗口必须为正整数', () => {
		expect(validateSettings(settings({ contextWindow: 0 }))).toEqual({
			field: 'contextWindow',
			code: 'context-window-invalid',
		})
		expect(validateSettings(settings({ contextWindow: 1.5 }))).toEqual({
			field: 'contextWindow',
			code: 'context-window-invalid',
		})
	})

	it('最大输出不能超过上下文窗口', () => {
		expect(validateSettings(settings({ maxTokens: 9000 }))).toEqual({
			field: 'maxTokens',
			code: 'max-tokens-over-context',
		})
		expect(validateSettings(settings({ maxTokens: 0 }))).toEqual({
			field: 'maxTokens',
			code: 'max-tokens-invalid',
		})
	})

	it('温度限定在 0 到 2', () => {
		expect(validateSettings(settings({ temperature: 2.1 }))).toEqual({
			field: 'temperature',
			code: 'temperature-invalid',
		})
	})
})

describe('配置映射', () => {
	it('输出完整能力位', () => {
		expect(settingsToCapabilities(settings({ vision: false, replayReasoning: true }))).toEqual({
			tools: true,
			streaming: true,
			reasoning: true,
			namedToolChoice: true,
			contextWindow: 8000,
			vision: false,
			replayReasoning: true,
		})
	})

	it('去掉首尾空白，空思考档位与空密钥不下发', () => {
		expect(
			settingsToLLM(settings({ baseURL: ' https://a.test/v1 ', model: ' m ', reasoning: '' }))
		).toEqual({
			baseURL: 'https://a.test/v1',
			model: 'm',
			capabilities: expect.objectContaining({ contextWindow: 8000 }),
		})

		expect(settingsToLLM(settings({ reasoning: 'high' }), 'sk-1')).toMatchObject({
			apiKey: 'sk-1',
			reasoning: 'high',
		})
	})

	it('没有生成参数时不下发', () => {
		expect(settingsToGeneration(settings({ maxTokens: undefined, temperature: undefined }))).toBe(
			undefined
		)
	})

	it('只下发填写的生成参数', () => {
		expect(settingsToGeneration(settings({ maxTokens: 64, temperature: undefined }))).toEqual({
			maxTokens: 64,
		})
	})

	it('以当前生成参数为底，保留 topP 并清理被移除的字段', () => {
		expect(
			settingsToGeneration(settings({ maxTokens: 64, temperature: undefined }), {
				topP: 0.9,
				temperature: 0.5,
			})
		).toEqual({ topP: 0.9, maxTokens: 64 })
		expect(settingsToGeneration(settings({ maxTokens: undefined, temperature: undefined }), { topP: 0.9 })).toEqual({
			topP: 0.9,
		})
	})
})

describe('transportChanged', () => {
	it('仅有思考档位变化时不重建 transport', () => {
		expect(transportChanged(settings({ reasoning: 'high' }), model)).toBe(false)
	})

	it('地址、模型或能力变化需要重建', () => {
		expect(transportChanged(settings({ baseURL: 'https://b.test/v1' }), model)).toBe(true)
		expect(transportChanged(settings({ model: 'other' }), model)).toBe(true)
		expect(transportChanged(settings({ vision: false }), model)).toBe(true)
	})

	it('仅尾部斜杠或首尾空白差异不算换地址', () => {
		expect(
			transportChanged(settings({ baseURL: ' https://api.example.com/v1/ ' }), model)
		).toBe(false)
	})

	it('模型缺失时视为需要重建', () => {
		expect(transportChanged(settings(), null)).toBe(true)
	})
})

describe('settingsView', () => {
	it('附带密钥配置状态', () => {
		expect(settingsView(settings(), model).hasApiKey).toBe(true)
		expect(settingsView(settings(), null).hasApiKey).toBe(false)
	})
})
