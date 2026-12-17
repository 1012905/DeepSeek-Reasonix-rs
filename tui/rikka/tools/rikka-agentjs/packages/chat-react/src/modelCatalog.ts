/**
 * 模型目录：供应商 → 模型的 UI 侧配置与本地存储
 *
 * 只服务聊天组件的设置面板，不进入 Agent / LLM 运行时；供应商固定为
 * OpenAI 兼容端点与 Bearer 密钥
 */
import {
	type ChatReasoningOption,
	type ChatSettings,
	normalizeBaseURL,
} from '@rikka-agentjs/chat-core'

export const MODEL_CATALOG_STORAGE_KEY = 'rikka-agentjs:model-catalog'

/** 供应商下的一把密钥；明文存本地 UI 存储，不进快照 */
export interface CatalogProvider {
	id: string
	/** 展示名，可留空 */
	name: string
	baseURL: string
	apiKey: string
	models: CatalogModel[]
}

export interface CatalogModel {
	id: string
	/** wire 模型名，同时作为展示名 */
	model: string
	/** 上下文窗口；供应商未声明且未手填时为空 */
	contextWindow?: number
	/** 模型输出上限，作为请求的 maxTokens */
	maxOutputTokens?: number
	/** 采样温度，缺省表示不下发 */
	temperature?: number
	/** 是否接受图片输入；文本始终支持 */
	image: boolean
	/** 可选推理档位，值原样写入 reasoning_effort；空数组表示不支持推理 */
	reasoningLevels: string[]
	/** 是否把历史 assistant 消息的思考回传为 reasoning_content */
	replayReasoning: boolean
	tools: boolean
	streaming: boolean
	namedToolChoice: boolean
}

/** /models 返回的模型声明；字段只在供应商明确声明时才带 */
export interface FetchedModel {
	id: string
	contextWindow?: number
	maxOutputTokens?: number
	image?: boolean
}

export interface ModelCatalog {
	providers: CatalogProvider[]
	activeProviderId: string | null
	activeModelId: string | null
}

/** 可注入的存储，默认用 localStorage；SSR 或测试可传内存实现 */
export interface CatalogStorage {
	getItem(key: string): string | null
	setItem(key: string, value: string): void
}

let counter = 0

function uid(prefix: string): string {
	counter += 1
	return `${prefix}_${Date.now().toString(36)}${counter.toString(36)}`
}

function trimString(value: unknown): string | null {
	return typeof value === 'string' ? value.trim() : null
}

function positiveInteger(value: unknown): number | undefined {
	return typeof value === 'number' && Number.isInteger(value) && value > 0 ? value : undefined
}

function finiteNumber(value: unknown): number | undefined {
	return typeof value === 'number' && Number.isFinite(value) ? value : undefined
}

export function createCatalogProvider(name = ''): CatalogProvider {
	return { id: uid('provider'), name, baseURL: '', apiKey: '', models: [] }
}

export function createCatalogModel(model = ''): CatalogModel {
	return {
		id: uid('model'),
		model,
		image: false,
		reasoningLevels: [],
		replayReasoning: true,
		tools: true,
		streaming: true,
		namedToolChoice: true,
	}
}

/** 空目录；目录没有存档时就是它，不拿当前会话设置做预设 */
export function emptyCatalog(): ModelCatalog {
	return { providers: [], activeProviderId: null, activeModelId: null }
}

export function findCatalogProvider(
	catalog: ModelCatalog,
	providerId: string | null
): CatalogProvider | null {
	return catalog.providers.find((provider) => provider.id === providerId) ?? null
}

export function findCatalogModel(
	provider: CatalogProvider | null,
	modelId: string | null
): CatalogModel | null {
	return provider?.models.find((model) => model.id === modelId) ?? null
}

/** 按当前会话的地址与模型名匹配目录项，不参考目录里的旧选中项 */
export function catalogSelection(
	catalog: ModelCatalog,
	settings: ChatSettings
): { provider: CatalogProvider; model: CatalogModel } | null {
	const baseURL = normalizeBaseURL(settings.baseURL)
	const model = settings.model.trim()
	for (const provider of catalog.providers) {
		if (normalizeBaseURL(provider.baseURL) !== baseURL) continue
		const matched = provider.models.find((entry) => entry.model.trim() === model)
		if (matched) return { provider, model: matched }
	}
	return null
}

/** 当前会话对应的目录模型；未命中返回 null */
export function activeCatalogModel(
	catalog: ModelCatalog,
	settings: ChatSettings
): CatalogModel | null {
	return catalogSelection(catalog, settings)?.model ?? null
}

/** 目录增删后清掉指向已删除条目的选中项 */
export function retainActiveSelection(catalog: ModelCatalog): ModelCatalog {
	const provider = findCatalogProvider(catalog, catalog.activeProviderId)
	const model = findCatalogModel(provider, catalog.activeModelId)
	return {
		...catalog,
		activeProviderId: provider?.id ?? null,
		activeModelId: model?.id ?? null,
	}
}

/** 把目录选择映射成 ChatSettings；缺失选择时返回 null */
export function settingsForCatalog(
	catalog: ModelCatalog,
	providerId: string | null,
	modelId: string | null,
	base: ChatSettings
): ChatSettings | null {
	const provider = findCatalogProvider(catalog, providerId)
	const model = findCatalogModel(provider, modelId)
	if (!provider || !model) return null
	const contextWindow = model.contextWindow
	if (contextWindow === undefined) return null
	const reasoning = model.reasoningLevels.includes(base.reasoning) ? base.reasoning : ''
	const { maxTokens: _maxTokens, temperature: _temperature, ...rest } = base
	const next: ChatSettings = {
		...rest,
		baseURL: provider.baseURL.trim(),
		model: model.model.trim(),
		reasoning,
		contextWindow,
		maxTokens: model.maxOutputTokens,
		tools: model.tools,
		streaming: model.streaming,
		vision: model.image,
		reasoningSupported: model.reasoningLevels.length > 0,
		namedToolChoice: model.namedToolChoice,
		replayReasoning: model.replayReasoning,
	}
	if (model.temperature !== undefined) next.temperature = model.temperature
	return next
}

/** 头部与设置面板共用的档位列表，空串始终表示「不指定」；同值会话档位保留展示名 */
export function catalogReasoningOptions(
	model: CatalogModel,
	sessionOptions?: readonly ChatReasoningOption[]
): ChatReasoningOption[] {
	return [{ value: '' }, ...model.reasoningLevels.map((value) => ({ value }))].map((option) => {
		const label = sessionOptions?.find((entry) => entry.value === option.value)?.label
		return label ? { value: option.value, label } : option
	})
}

type UnknownRecord = Record<string, unknown>

function recordOf(value: unknown): UnknownRecord | null {
	return value !== null && typeof value === 'object' && !Array.isArray(value)
		? (value as UnknownRecord)
		: null
}

/** 读 token 数；兼容裸数字、数字字符串与 { value, unit }，单位不认识就放弃 */
function tokenCount(value: unknown): number | undefined {
	if (typeof value === 'number') return positiveInteger(value)
	if (typeof value === 'string') {
		const trimmed = value.trim()
		return /^\d+$/.test(trimmed) ? positiveInteger(Number(trimmed)) : undefined
	}
	const record = recordOf(value)
	if (!record) return undefined
	const unit = trimString(record.unit)
	if (unit !== null && !/^(?:token|tokens|tok)$/i.test(unit)) return undefined
	return tokenCount(record.value)
}

/** 按点分路径取值，中间节点必须是对象 */
function valueAt(record: UnknownRecord, path: string): unknown {
	let current: unknown = record
	for (const segment of path.split('.')) {
		const node = recordOf(current)
		if (!node) return undefined
		current = node[segment]
	}
	return current
}

const CONTEXT_PATHS = [
	'context_length',
	'context_window',
	'max_context_length',
	'max_input_tokens',
	'max_model_len',
	'n_ctx',
	'max_position_embeddings',
	'top_provider.context_length',
	'top_provider.context_window',
	'limits.max_context_window',
	'limits.context_window',
	'capabilities.context_window',
	'capabilities.max_context_length',
]

const MAX_OUTPUT_PATHS = [
	'max_output_tokens',
	'max_completion_tokens',
	'max_output_length',
	'max_tokens',
	'output_token_limit',
	'top_provider.max_completion_tokens',
	'top_provider.max_output_tokens',
	'limits.max_output_tokens',
	'capabilities.max_output_tokens',
]

const MODALITY_PATHS = [
	'input_modalities',
	'architecture.input_modalities',
	'modalities',
	'input_types',
]

const IMAGE_FLAGS = [
	'vision',
	'supports_vision',
	'multimodal',
	'capabilities.vision',
	'capabilities.image',
]

const IMAGE_TYPES = new Set(['image', 'vision', 'image_input', 'multimodal'])

function supportedCount(
	record: UnknownRecord,
	path: string,
	keys: readonly string[]
): number | undefined {
	const list = valueAt(record, path)
	if (!Array.isArray(list)) return undefined
	for (const item of list) {
		const modality = recordOf(item)
		const supported = recordOf(modality?.supported_inputs)
		if (!supported) continue
		for (const key of keys) {
			const count = tokenCount(supported[key])
			if (count !== undefined) return count
		}
	}
	return undefined
}

function declaredContextWindow(record: UnknownRecord): number | undefined {
	for (const path of ['input_modalities', 'architecture.input_modalities']) {
		const count = supportedCount(record, path, [
			'max_context_length',
			'context_length',
			'max_input_tokens',
		])
		if (count !== undefined) return count
	}
	for (const path of CONTEXT_PATHS) {
		const count = tokenCount(valueAt(record, path))
		if (count !== undefined) return count
	}
	return undefined
}

function declaredMaxOutput(record: UnknownRecord): number | undefined {
	for (const path of ['output_modalities', 'architecture.output_modalities']) {
		const count = supportedCount(record, path, [
			'max_output_tokens',
			'max_completion_tokens',
			'max_tokens',
		])
		if (count !== undefined) return count
	}
	for (const path of MAX_OUTPUT_PATHS) {
		const count = tokenCount(valueAt(record, path))
		if (count !== undefined) return count
	}
	return undefined
}

function typeName(item: unknown): string {
	if (typeof item === 'string') return item.trim().toLowerCase()
	const record = recordOf(item)
	if (!record) return ''
	for (const key of ['type', 'name', 'modality']) {
		const value = trimString(record[key])
		if (value !== null) return value.toLowerCase()
	}
	return ''
}

/** 只认明确声明：布尔开关、输入模态列表或 features；都没出现时返回 undefined */
function declaredImage(record: UnknownRecord): boolean | undefined {
	for (const path of IMAGE_FLAGS) {
		if (valueAt(record, path) === true) return true
	}
	let declared = false
	for (const path of MODALITY_PATHS) {
		const list = valueAt(record, path)
		if (!Array.isArray(list)) continue
		declared = true
		if (list.some((item) => IMAGE_TYPES.has(typeName(item)))) return true
	}
	const features = valueAt(record, 'features')
	if (Array.isArray(features)) {
		declared = true
		if (
			features.some(
				(item) => typeof item === 'string' && IMAGE_TYPES.has(item.trim().toLowerCase())
			)
		) {
			return true
		}
	}
	for (const path of IMAGE_FLAGS) {
		if (valueAt(record, path) === false) return false
	}
	return declared ? false : undefined
}

/** 已弃用的条目不拉；状态只在明确写成 deprecated 时才算 */
function isDeprecated(record: UnknownRecord): boolean {
	if (record.deprecated === true) return true
	const status = trimString(record.status)
	return status !== null && status.toLowerCase() === 'deprecated'
}

/** 从 /models 拉取模型声明；只做 OpenAI 兼容的 GET，不写存储 */
export async function fetchProviderModels(
	provider: Pick<CatalogProvider, 'baseURL' | 'apiKey'>,
	fetchImpl?: typeof fetch
): Promise<FetchedModel[]> {
	const request = fetchImpl ?? (typeof fetch === 'function' ? fetch : undefined)
	if (!request) throw new Error('fetch is unavailable')
	const baseURL = normalizeBaseURL(provider.baseURL)
	if (baseURL === '') throw new Error('baseURL is empty')
	const key = provider.apiKey.trim()
	const response = await request(`${baseURL}/models`, {
		method: 'GET',
		headers: {
			Accept: 'application/json',
			...(key ? { Authorization: `Bearer ${key}` } : {}),
		},
	})
	if (!response.ok) throw new Error(`HTTP ${response.status} ${response.statusText}`.trim())
	const data: unknown = await response.json()
	const entries = Array.isArray(data)
		? data
		: data && typeof data === 'object' && Array.isArray((data as { data?: unknown }).data)
			? (data as { data: unknown[] }).data
			: []
	const models: FetchedModel[] = []
	const seen = new Set<string>()
	for (const entry of entries) {
		const record = recordOf(entry)
		const id = typeof entry === 'string' ? entry.trim() : (trimString(record?.id) ?? '')
		if (id === '' || seen.has(id)) continue
		if (record && isDeprecated(record)) continue
		seen.add(id)
		if (!record) {
			models.push({ id })
			continue
		}
		const contextWindow = declaredContextWindow(record)
		const maxOutputTokens = declaredMaxOutput(record)
		const image = declaredImage(record)
		models.push({
			id,
			...(contextWindow !== undefined ? { contextWindow } : {}),
			...(maxOutputTokens !== undefined ? { maxOutputTokens } : {}),
			...(image !== undefined ? { image } : {}),
		})
	}
	return models
}

function readModel(raw: unknown): CatalogModel | null {
	if (!raw || typeof raw !== 'object') return null
	const record = raw as Record<string, unknown>
	const id = trimString(record.id)
	const model = trimString(record.model)
	const contextWindow = positiveInteger(record.contextWindow)
	if (!id || !model) return null
	const levels = Array.isArray(record.reasoningLevels)
		? Array.from(
				new Set(
					record.reasoningLevels
						.map((value) => trimString(value))
						.filter((value): value is string => value !== null && value !== '')
				)
			)
		: []
	const maxOutputTokens = positiveInteger(record.maxOutputTokens)
	const temperature = finiteNumber(record.temperature)
	return {
		id,
		model,
		...(contextWindow !== undefined ? { contextWindow } : {}),
		...(maxOutputTokens !== undefined ? { maxOutputTokens } : {}),
		...(temperature !== undefined ? { temperature } : {}),
		image: record.image === true,
		reasoningLevels: levels,
		replayReasoning: record.replayReasoning !== false,
		tools: record.tools !== false,
		streaming: record.streaming !== false,
		namedToolChoice: record.namedToolChoice !== false,
	}
}

function readProvider(raw: unknown): CatalogProvider | null {
	if (!raw || typeof raw !== 'object') return null
	const record = raw as Record<string, unknown>
	const id = trimString(record.id)
	const baseURL = trimString(record.baseURL)
	if (!id || baseURL === null) return null
	const models = Array.isArray(record.models)
		? record.models.map(readModel).filter((model): model is CatalogModel => model !== null)
		: []
	return {
		id,
		name: trimString(record.name) ?? '',
		baseURL,
		apiKey: trimString(record.apiKey) ?? '',
		models,
	}
}

function readCatalog(storage: CatalogStorage | null): ModelCatalog | null {
	if (!storage) return null
	let raw: string | null
	try {
		raw = storage.getItem(MODEL_CATALOG_STORAGE_KEY)
	} catch {
		return null
	}
	if (!raw) return null
	let data: unknown
	try {
		data = JSON.parse(raw) as unknown
	} catch {
		return null
	}
	if (!data || typeof data !== 'object') return null
	const record = data as Record<string, unknown>
	const providers = Array.isArray(record.providers)
		? record.providers
				.map(readProvider)
				.filter((provider): provider is CatalogProvider => provider !== null)
		: []
	const activeProviderId = trimString(record.activeProviderId)
	const activeModelId = trimString(record.activeModelId)
	const activeProvider = providers.find((provider) => provider.id === activeProviderId)
	return {
		providers,
		activeProviderId: activeProvider ? activeProviderId : null,
		activeModelId: activeProvider?.models.some((model) => model.id === activeModelId)
			? activeModelId
			: null,
	}
}

function writeCatalog(storage: CatalogStorage | null, catalog: ModelCatalog): void {
	if (!storage) return
	try {
		storage.setItem(MODEL_CATALOG_STORAGE_KEY, JSON.stringify(catalog))
	} catch {
		// 本地存储不可用时只影响持久化，不影响本次会话
	}
}

function defaultStorage(): CatalogStorage | null {
	try {
		return typeof localStorage === 'undefined' ? null : localStorage
	} catch {
		return null
	}
}

/** 目录的读取与写入；不传 storage 时按浏览器 localStorage 处理 */
export class ModelCatalogStore {
	private readonly storage: CatalogStorage | null
	private catalog: ModelCatalog | null | undefined

	constructor(storage?: CatalogStorage | null) {
		this.storage = storage === undefined ? defaultStorage() : storage
	}

	get(): ModelCatalog | null {
		if (this.catalog === undefined) this.catalog = readCatalog(this.storage)
		return this.catalog
	}

	save(catalog: ModelCatalog): void {
		this.catalog = catalog
		writeCatalog(this.storage, catalog)
	}
}
