import type { ChatSettings } from '@rikka-agentjs/chat-core'
import { describe, expect, it } from 'vitest'

import {
	type CatalogStorage,
	MODEL_CATALOG_STORAGE_KEY,
	type ModelCatalog,
	ModelCatalogStore,
	activeCatalogModel,
	catalogReasoningOptions,
	createCatalogModel,
	createCatalogProvider,
	fetchProviderModels,
	retainActiveSelection,
	settingsForCatalog,
} from './modelCatalog'

const SETTINGS: ChatSettings = {
	baseURL: 'https://api.test/v1',
	model: 'test-model',
	reasoning: '',
	contextWindow: 8192,
	maxTokens: 1024,
	temperature: 0.2,
	tools: true,
	streaming: true,
	vision: true,
	reasoningSupported: true,
	namedToolChoice: true,
	replayReasoning: true,
}

function memoryStorage(): CatalogStorage {
	const values = new Map<string, string>()
	return {
		getItem: (key) => values.get(key) ?? null,
		setItem: (key, value) => {
			values.set(key, value)
		},
	}
}

describe('模型目录', () => {
	it('把目录选择映射成 ChatSettings 并按目录收敛推理档位', () => {
		const entry = createCatalogProvider('测试')
		entry.baseURL = ' https://api.test/v1 '
		entry.models.push(createCatalogModel('next-model'))
		const model = entry.models[0]
		model.contextWindow = 16_000
		model.maxOutputTokens = 4096
		model.temperature = 0.5
		model.image = true
		model.reasoningLevels = ['low', 'high']
		model.replayReasoning = true
		model.tools = false
		const catalog: ModelCatalog = {
			providers: [entry],
			activeProviderId: entry.id,
			activeModelId: model.id,
		}

		const next = settingsForCatalog(catalog, entry.id, model.id, {
			...SETTINGS,
			reasoning: 'medium',
		})

		expect(next).toMatchObject({
			baseURL: 'https://api.test/v1',
			model: 'next-model',
			reasoning: '',
			contextWindow: 16_000,
			maxTokens: 4096,
			temperature: 0.5,
			vision: true,
			reasoningSupported: true,
			replayReasoning: true,
			tools: false,
		})

		const high = settingsForCatalog(catalog, entry.id, model.id, {
			...SETTINGS,
			reasoning: 'high',
		})
		expect(high?.reasoning).toBe('high')
	})

	it('目录为空或选择缺失时返回 null', () => {
		const entry = createCatalogProvider('空')
		const catalog: ModelCatalog = {
			providers: [entry],
			activeProviderId: entry.id,
			activeModelId: null,
		}

		expect(settingsForCatalog(catalog, entry.id, null, SETTINGS)).toBeNull()
		expect(settingsForCatalog(catalog, null, null, SETTINGS)).toBeNull()
	})

	it('按当前会话匹配目录模型，忽略过期的选中项', () => {
		const entry = createCatalogProvider('供应商')
		entry.baseURL = 'https://api.test/v1'
		const other = createCatalogModel('other-model')
		const current = createCatalogModel('test-model')
		entry.models.push(other, current)
		const catalog: ModelCatalog = {
			providers: [entry],
			activeProviderId: entry.id,
			activeModelId: other.id,
		}

		expect(activeCatalogModel(catalog, SETTINGS)).toBe(current)
		expect(catalogReasoningOptions(current).map((option) => option.value)).toEqual([''])
	})

	it('模型未配置最大输出时清空旧值', () => {
		const entry = createCatalogProvider('供应商')
		entry.baseURL = 'https://api.test/v1'
		const model = createCatalogModel('no-limit')
		model.contextWindow = 8192
		entry.models.push(model)
		const catalog: ModelCatalog = {
			providers: [entry],
			activeProviderId: entry.id,
			activeModelId: model.id,
		}

		const next = settingsForCatalog(catalog, entry.id, model.id, SETTINGS)

		expect(next?.maxTokens).toBeUndefined()
		expect(next?.temperature).toBeUndefined()
	})

	it('删除目录条目后清掉过期的选中项', () => {
		const entry = createCatalogProvider('删除')
		entry.baseURL = 'https://api.test/v1'
		const model = createCatalogModel('gone')
		entry.models.push(model)
		const catalog: ModelCatalog = {
			providers: [entry],
			activeProviderId: entry.id,
			activeModelId: model.id,
		}

		expect(retainActiveSelection(catalog).activeModelId).toBe(model.id)

		const removed = retainActiveSelection({ ...catalog, providers: [] })
		expect(removed.activeProviderId).toBeNull()
		expect(removed.activeModelId).toBeNull()
	})

	it('存储往返并丢弃损坏条目', () => {
		const storage = memoryStorage()
		const entry = createCatalogProvider('本地')
		entry.baseURL = 'https://local.test/v1'
		entry.apiKey = 'sk-test'
		const model = createCatalogModel('local-model')
		model.reasoningLevels = ['low', 'high']
		entry.models.push(model)
		const catalog: ModelCatalog = {
			providers: [entry],
			activeProviderId: entry.id,
			activeModelId: model.id,
		}

		new ModelCatalogStore(storage).save(catalog)

		const loaded = new ModelCatalogStore(storage).get()
		expect(loaded).toEqual(catalog)

		storage.setItem(
			MODEL_CATALOG_STORAGE_KEY,
			JSON.stringify({ providers: [{ id: 'p', baseURL: '' }, 'bad'] })
		)
		const broken = new ModelCatalogStore(storage).get()
		expect(broken?.providers).toEqual([{ id: 'p', name: '', baseURL: '', apiKey: '', models: [] }])
		expect(broken?.activeProviderId).toBeNull()
	})

	it('模型缺少能力位时默认开启', () => {
		const storage = memoryStorage()
		storage.setItem(
			MODEL_CATALOG_STORAGE_KEY,
			JSON.stringify({
				providers: [
					{
						id: 'p',
						name: 'P',
						baseURL: 'https://api.test/v1',
						apiKey: '',
						models: [{ id: 'm', model: 'partial', contextWindow: 8192 }],
					},
				],
				activeProviderId: 'p',
				activeModelId: 'm',
			})
		)

		const model = new ModelCatalogStore(storage).get()?.providers[0].models[0]

		expect(model).toMatchObject({
			tools: true,
			streaming: true,
			namedToolChoice: true,
			replayReasoning: true,
		})
		expect(model?.temperature).toBeUndefined()
	})

	it('目录模型缺上下文窗口时不可选用', () => {
		const entry = createCatalogProvider('空窗口')
		entry.baseURL = 'https://api.test/v1'
		const model = createCatalogModel('no-context')
		entry.models.push(model)
		const catalog: ModelCatalog = {
			providers: [entry],
			activeProviderId: entry.id,
			activeModelId: model.id,
		}

		expect(settingsForCatalog(catalog, entry.id, model.id, SETTINGS)).toBeNull()
	})

	it('从 /models 拉取模型声明并去重', async () => {
		const request: { url?: string; init?: RequestInit } = {}
		const fetchMock = (async (url: string | URL | Request, init?: RequestInit) => {
			request.url = typeof url === 'string' ? url : url instanceof URL ? url.toString() : url.url
			request.init = init
			return new Response(
				JSON.stringify({
					data: [
						{
							id: 'alpha',
							context_length: 262144,
							input_modalities: [
								{
									type: 'text',
									supported_inputs: {
										max_context_length: { value: 262144, unit: 'token' },
									},
								},
								{
									type: 'image',
									supported_inputs: { sources: { type: 'enum', values: ['url', 'base64'] } },
								},
							],
						},
						{
							id: 'beta',
							top_provider: { context_length: 131072, max_completion_tokens: 8192 },
							input_modalities: [{ type: 'text' }],
						},
						{ id: 'alpha' },
						'sorted',
						{ id: 'old', status: 'deprecated', context_length: 8192 },
						{ id: 'gamma' },
					],
				})
			)
		}) as typeof fetch

		const models = await fetchProviderModels(
			{ baseURL: 'https://api.test/v1/', apiKey: 'sk-test' },
			fetchMock
		)

		expect(models).toEqual([
			{ id: 'alpha', contextWindow: 262144, image: true },
			{ id: 'beta', contextWindow: 131072, maxOutputTokens: 8192, image: false },
			{ id: 'sorted' },
			{ id: 'gamma' },
		])
		expect(request.url).toBe('https://api.test/v1/models')
		expect((request.init?.headers as Record<string, string>).Authorization).toBe('Bearer sk-test')
	})

	it('缺失与单位不明的声明留空，不猜值', async () => {
		const fetchMock = (async () =>
			new Response(
				JSON.stringify({
					data: [
						{
							id: 'odd',
							input_modalities: [
								{
									type: 'text',
									supported_inputs: { max_context_length: { value: 128, unit: '1k' } },
								},
							],
						},
					],
				})
			)) as typeof fetch

		await expect(
			fetchProviderModels({ baseURL: 'https://api.test/v1', apiKey: '' }, fetchMock)
		).resolves.toEqual([{ id: 'odd', image: false }])
	})
})
