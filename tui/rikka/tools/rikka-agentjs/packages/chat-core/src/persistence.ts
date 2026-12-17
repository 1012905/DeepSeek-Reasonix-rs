/**
 * 会话持久化：工作区索引、单会话记录、可注入存储与内置适配器
 *
 * 存储只保存 JSON 可序列化的会话数据；不保存 ChatItem、草稿、密钥与轨迹
 */
import type { AgentMessage, Usage } from '@rikka-agentjs/agent'

import type { ChatSettings } from './types'

export const CHAT_STORAGE_VERSION = 1

/** 工作区索引：只放列表与全局设置，不重复会话正文 */
export interface ChatWorkspaceIndex {
	version: typeof CHAT_STORAGE_VERSION
	activeId: string | null
	settings: ChatSettings | null
	/** 持久化时的会话顺序，恢复时按记录里的 updatedAt 重新排序 */
	sessionIds: string[]
}

/** 单会话记录：消息与累计用量，可直接交给 Agent 恢复 */
export interface ChatSessionRecord {
	version: typeof CHAT_STORAGE_VERSION
	id: string
	title: string
	/** 用户改过标题，恢复后不再跟随首条消息 */
	renamed: boolean
	createdAt: number
	updatedAt: number
	/** 后台会话收尾后未读 */
	unread: boolean
	/** 消息正文含图片 data URL，体积由宿主存储介质决定 */
	messages: AgentMessage[]
	usage: Usage
}

/** 持久化接口；所有方法都可能失败，由 ChatWorkspaceStore 统一上报 */
export interface ChatStorage {
	readIndex(): Promise<ChatWorkspaceIndex | null>
	writeIndex(index: ChatWorkspaceIndex): Promise<void>
	readSession(id: string): Promise<ChatSessionRecord | null>
	writeSession(record: ChatSessionRecord): Promise<void>
	deleteSession(id: string): Promise<void>
}

export type ChatStorageErrorCode = 'version' | 'format' | 'unavailable'

export class ChatStorageError extends Error {
	readonly code: ChatStorageErrorCode

	constructor(code: ChatStorageErrorCode, message: string) {
		super(message)
		this.name = 'ChatStorageError'
		this.code = code
	}
}

const asUnavailable = (error: unknown, message: string): ChatStorageError =>
	error instanceof ChatStorageError
		? error
		: new ChatStorageError(
			'unavailable',
			`${message}: ${error instanceof Error ? error.message : String(error)}`
		)

function isObject(value: unknown): value is Record<string, unknown> {
	return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function isFiniteNumber(value: unknown): value is number {
	return typeof value === 'number' && Number.isFinite(value)
}

function optionalFiniteNumber(value: unknown): boolean {
	return value === undefined || isFiniteNumber(value)
}

function isMessageContent(value: unknown): boolean {
	if (typeof value === 'string') return true
	if (!Array.isArray(value)) return false
	return value.every((part) => {
		if (!isObject(part)) return false
		switch (part.type) {
			case 'text':
				return typeof part.text === 'string'
			case 'image':
				return (
					typeof part.url === 'string' &&
					(part.mimeType === undefined || typeof part.mimeType === 'string') &&
					(part.detail === undefined ||
						part.detail === 'auto' ||
						part.detail === 'low' ||
						part.detail === 'high')
				)
			case 'file':
				return (
					typeof part.name === 'string' &&
					typeof part.url === 'string' &&
					typeof part.mimeType === 'string'
				)
			default:
				return false
		}
	})
}

function isToolCall(value: unknown): boolean {
	return (
		isObject(value) &&
		typeof value.id === 'string' &&
		typeof value.name === 'string' &&
		typeof value.arguments === 'string'
	)
}

function isAgentMessage(value: unknown): value is AgentMessage {
	if (!isObject(value)) return false
	if (typeof value.id !== 'string' || value.id === '') return false
	if (!isFiniteNumber(value.createdAt)) return false

	switch (value.role) {
		case 'system':
			return (
				typeof value.content === 'string' &&
				(value.source === undefined || value.source === 'compression')
			)
		case 'user':
			return isMessageContent(value.content)
		case 'assistant':
			return (
				(value.content === null || typeof value.content === 'string') &&
				(value.reasoning === undefined || typeof value.reasoning === 'string') &&
				(value.interrupted === undefined || typeof value.interrupted === 'boolean') &&
				(value.toolCalls === undefined ||
					(Array.isArray(value.toolCalls) && value.toolCalls.every(isToolCall)))
			)
		case 'tool':
			return (
				typeof value.toolCallId === 'string' &&
				typeof value.content === 'string' &&
				(value.isError === undefined || typeof value.isError === 'boolean')
			)
		default:
			return false
	}
}

function isUsage(value: unknown): value is Usage {
	return (
		isObject(value) &&
		isFiniteNumber(value.promptTokens) &&
		isFiniteNumber(value.completionTokens) &&
		isFiniteNumber(value.totalTokens) &&
		optionalFiniteNumber(value.cachedTokens) &&
		optionalFiniteNumber(value.reasoningTokens)
	)
}

function copyUsage(value: Usage): Usage {
	return {
		promptTokens: value.promptTokens,
		completionTokens: value.completionTokens,
		totalTokens: value.totalTokens,
		...(value.cachedTokens !== undefined ? { cachedTokens: value.cachedTokens } : {}),
		...(value.reasoningTokens !== undefined ? { reasoningTokens: value.reasoningTokens } : {}),
	}
}

function assertVersion(value: Record<string, unknown>): void {
	if (value.version !== CHAT_STORAGE_VERSION) {
		throw new ChatStorageError(
			'version',
			`Unsupported chat storage version: ${String(value.version)}`
		)
	}
}

/** 校验并复制索引；版本或结构不符抛出，设置值是否可用由 store 判断 */
export function normalizeWorkspaceIndex(value: unknown): ChatWorkspaceIndex {
	if (!isObject(value))
		throw new ChatStorageError('format', 'Chat workspace index is not an object')
	assertVersion(value)
	if (
		!Array.isArray(value.sessionIds) ||
		!value.sessionIds.every((id) => typeof id === 'string' && id !== '')
	) {
		throw new ChatStorageError('format', 'Chat workspace index has invalid session ids')
	}
	if (value.activeId !== null && typeof value.activeId !== 'string') {
		throw new ChatStorageError('format', 'Chat workspace index has invalid active id')
	}

	let settings: ChatSettings | null = null
	if (value.settings !== null) {
		if (!isChatSettings(value.settings)) {
			throw new ChatStorageError('format', 'Chat workspace index has invalid settings')
		}
		settings = { ...value.settings }
	}

	return {
		version: CHAT_STORAGE_VERSION,
		activeId: value.activeId,
		settings,
		sessionIds: [...new Set(value.sessionIds)],
	}
}

function isChatSettings(value: unknown): value is ChatSettings {
	return (
		isObject(value) &&
		typeof value.baseURL === 'string' &&
		typeof value.model === 'string' &&
		typeof value.reasoning === 'string' &&
		isFiniteNumber(value.contextWindow) &&
		optionalFiniteNumber(value.maxTokens) &&
		optionalFiniteNumber(value.temperature) &&
		typeof value.tools === 'boolean' &&
		typeof value.streaming === 'boolean' &&
		typeof value.vision === 'boolean' &&
		typeof value.reasoningSupported === 'boolean' &&
		typeof value.namedToolChoice === 'boolean' &&
		typeof value.replayReasoning === 'boolean'
	)
}

/** 校验并复制会话记录；消息只做结构校验，配对的工具结果由 Agent 恢复时处理 */
export function normalizeSessionRecord(value: unknown): ChatSessionRecord {
	if (!isObject(value)) throw new ChatStorageError('format', 'Chat session record is not an object')
	assertVersion(value)
	if (typeof value.id !== 'string' || value.id === '') {
		throw new ChatStorageError('format', 'Chat session record has invalid id')
	}
	if (typeof value.title !== 'string' || typeof value.renamed !== 'boolean') {
		throw new ChatStorageError('format', `Chat session ${value.id} has invalid title`)
	}
	if (typeof value.unread !== 'boolean') {
		throw new ChatStorageError('format', `Chat session ${value.id} has invalid unread flag`)
	}
	if (!isFiniteNumber(value.createdAt) || !isFiniteNumber(value.updatedAt)) {
		throw new ChatStorageError('format', `Chat session ${value.id} has invalid timestamps`)
	}
	if (!Array.isArray(value.messages) || !value.messages.every(isAgentMessage)) {
		throw new ChatStorageError('format', `Chat session ${value.id} has invalid messages`)
	}
	if (!isUsage(value.usage)) {
		throw new ChatStorageError('format', `Chat session ${value.id} has invalid usage`)
	}

	return {
		version: CHAT_STORAGE_VERSION,
		id: value.id,
		title: value.title,
		renamed: value.renamed,
		createdAt: value.createdAt,
		updatedAt: value.updatedAt,
		unread: value.unread,
		messages: value.messages as AgentMessage[],
		usage: copyUsage(value.usage),
	}
}

function clone<T>(value: T): T {
	if (typeof structuredClone === 'function') return structuredClone(value)
	return JSON.parse(JSON.stringify(value)) as T
}

/** 内存存储，供测试、SSR 与宿主要求不写盘的场景使用 */
export class MemoryChatStorage implements ChatStorage {
	private index: ChatWorkspaceIndex | null = null
	private readonly sessions = new Map<string, ChatSessionRecord>()

	async readIndex(): Promise<ChatWorkspaceIndex | null> {
		return this.index ? clone(this.index) : null
	}

	async writeIndex(index: ChatWorkspaceIndex): Promise<void> {
		this.index = clone(index)
	}

	async readSession(id: string): Promise<ChatSessionRecord | null> {
		const record = this.sessions.get(id)
		return record ? clone(record) : null
	}

	async writeSession(record: ChatSessionRecord): Promise<void> {
		this.sessions.set(record.id, clone(record))
	}

	async deleteSession(id: string): Promise<void> {
		this.sessions.delete(id)
	}
}

export interface LocalStorageChatStorageOptions {
	/** 默认取 globalThis.localStorage */
	storage?: Storage
	/** 键前缀，默认 rikka-agentjs:chat */
	keyPrefix?: string
}

function readJSON(storage: Storage, key: string): unknown {
	const raw = storage.getItem(key)
	if (raw === null) return null
	try {
		return JSON.parse(raw)
	} catch {
		throw new ChatStorageError('format', `Cannot parse chat storage key: ${key}`)
	}
}

function writeJSON(storage: Storage, key: string, value: unknown): void {
	storage.setItem(key, JSON.stringify(value))
}

/** localStorage 适配器；只适合小历史，图片多的会话应换 IndexedDB 或宿主后端 */
export function createLocalStorageChatStorage(
	options: LocalStorageChatStorageOptions = {}
): ChatStorage {
	const storage =
		options.storage ?? (typeof globalThis !== 'undefined' ? globalThis.localStorage : undefined)
	if (!storage) throw new ChatStorageError('unavailable', 'localStorage is not available')
	const prefix = options.keyPrefix ?? 'rikka-agentjs:chat'
	const indexKey = `${prefix}:index`
	const sessionKey = (id: string) => `${prefix}:session:${id}`

	return {
		async readIndex() {
			return readJSON(storage, indexKey) as ChatWorkspaceIndex | null
		},
		async writeIndex(index) {
			writeJSON(storage, indexKey, index)
		},
		async readSession(id) {
			return readJSON(storage, sessionKey(id)) as ChatSessionRecord | null
		},
		async writeSession(record) {
			writeJSON(storage, sessionKey(record.id), record)
		},
		async deleteSession(id) {
			storage.removeItem(sessionKey(id))
		},
	}
}

export interface IndexedDBChatStorageOptions {
	/** 数据库名，默认 rikka-agentjs-chat */
	databaseName?: string
	/** 对象仓库名，默认 records；已有库缺该仓库时会升一版补建 */
	storeName?: string
	/** 注入 IDBFactory，测试或多实例环境使用；默认 globalThis.indexedDB */
	factory?: IDBFactory
}

/** IndexedDB 适配器；异步、配额大，适合含图片的完整历史 */
export function createIndexedDBChatStorage(options: IndexedDBChatStorageOptions = {}): ChatStorage {
	const factory =
		options.factory ?? (typeof globalThis !== 'undefined' ? globalThis.indexedDB : undefined)
	if (!factory) throw new ChatStorageError('unavailable', 'IndexedDB is not available')
	const databaseName = options.databaseName ?? 'rikka-agentjs-chat'
	const storeName = options.storeName ?? 'records'
	const INDEX_KEY = 'index'
	const sessionKey = (id: string) => `session:${id}`

	let opening: Promise<IDBDatabase> | null = null

	/** 打开指定版本；新建或升级时补建对象仓库 */
	const openAt = (version?: number): Promise<IDBDatabase> =>
		new Promise<IDBDatabase>((resolve, reject) => {
			let request: IDBOpenDBRequest
			try {
				request =
					version === undefined
						? factory.open(databaseName)
						: factory.open(databaseName, version)
			} catch (error) {
				reject(asUnavailable(error, 'Cannot open IndexedDB'))
				return
			}
			request.onupgradeneeded = () => {
				const db = request.result
				if (!db.objectStoreNames.contains(storeName)) db.createObjectStore(storeName)
			}
			request.onsuccess = () => resolve(request.result)
			request.onerror = () => {
				const error = request.error
				if (error instanceof DOMException && error.name === 'VersionError') {
					reject(error)
					return
				}
				reject(asUnavailable(error, 'Cannot open IndexedDB'))
			}
			request.onblocked = () =>
				reject(new ChatStorageError('unavailable', 'IndexedDB upgrade is blocked'))
		})

	const track = (db: IDBDatabase): IDBDatabase => {
		db.onversionchange = () => {
			db.close()
			opening = null
		}
		return db
	}

	/** 已有库缺对象仓库时升一版补建；其他实例抢先升级时按当前版本重开 */
	const open = (): Promise<IDBDatabase> => {
		if (opening) return opening
		opening = (async () => {
			const db = await openAt()
			if (db.objectStoreNames.contains(storeName)) return track(db)
			const version = db.version + 1
			db.close()
			const upgraded = await openAt(version).catch((error) => {
				if (error instanceof DOMException && error.name === 'VersionError') return openAt()
				throw error
			})
			if (upgraded.objectStoreNames.contains(storeName)) return track(upgraded)
			upgraded.close()
			throw new ChatStorageError('unavailable', `IndexedDB store "${storeName}" is missing`)
		})().catch((error) => {
			opening = null
			throw error
		})
		return opening
	}

	async function read(key: string): Promise<unknown> {
		const db = await open()
		return new Promise((resolve, reject) => {
			const tx = db.transaction(storeName, 'readonly')
			const request = tx.objectStore(storeName).get(key)
			request.onsuccess = () => resolve(request.result ?? null)
			request.onerror = () =>
				reject(asUnavailable(request.error, 'Cannot read IndexedDB'))
		})
	}

	async function allKeys(): Promise<string[]> {
		const db = await open()
		return new Promise((resolve, reject) => {
			const tx = db.transaction(storeName, 'readonly')
			const request = tx.objectStore(storeName).getAllKeys()
			request.onsuccess = () =>
				resolve(request.result.filter((key): key is string => typeof key === 'string'))
			request.onerror = () =>
				reject(asUnavailable(request.error, 'Cannot list IndexedDB'))
		})
	}

	async function write(key: string, value: unknown): Promise<void> {
		const db = await open()
		await new Promise<void>((resolve, reject) => {
			const tx = db.transaction(storeName, 'readwrite')
			tx.objectStore(storeName).put(value, key)
			tx.oncomplete = () => resolve()
			tx.onerror = () => reject(asUnavailable(tx.error, 'Cannot write IndexedDB'))
			tx.onabort = () => reject(asUnavailable(tx.error, 'IndexedDB write aborted'))
		})
	}

	async function remove(key: string): Promise<void> {
		const db = await open()
		await new Promise<void>((resolve, reject) => {
			const tx = db.transaction(storeName, 'readwrite')
			tx.objectStore(storeName).delete(key)
			tx.oncomplete = () => resolve()
			tx.onerror = () => reject(asUnavailable(tx.error, 'Cannot delete IndexedDB'))
			tx.onabort = () => reject(asUnavailable(tx.error, 'IndexedDB delete aborted'))
		})
	}

	return {
		async readIndex() {
			const raw = await read(INDEX_KEY)
			const scanned = (await allKeys())
				.filter((key) => key.startsWith('session:'))
				.map((key) => key.slice('session:'.length))
				.filter((id) => id !== '')
			if (!isObject(raw)) {
				if (scanned.length === 0) return null
				return {
					version: CHAT_STORAGE_VERSION,
					activeId: null,
					settings: null,
					sessionIds: scanned,
				}
			}
			if (raw.version !== CHAT_STORAGE_VERSION) {
				return raw as unknown as ChatWorkspaceIndex
			}
			const ids = new Set<string>()
			if (Array.isArray(raw.sessionIds)) {
				for (const value of raw.sessionIds) {
					if (typeof value === 'string' && value !== '') ids.add(value)
				}
			}
			for (const id of scanned) ids.add(id)
			return {
				version: CHAT_STORAGE_VERSION,
				activeId:
					typeof raw.activeId === 'string' && ids.has(raw.activeId) ? raw.activeId : null,
				settings: isObject(raw.settings)
					? (raw.settings as unknown as ChatWorkspaceIndex['settings'])
					: null,
				sessionIds: [...ids],
			}
		},
		async writeIndex(index) {
			await write(INDEX_KEY, index)
		},
		async readSession(id) {
			return (await read(sessionKey(id))) as ChatSessionRecord | null
		},
		async writeSession(record) {
			await write(sessionKey(record.id), record)
		},
		async deleteSession(id) {
			await remove(sessionKey(id))
		},
	}
}
