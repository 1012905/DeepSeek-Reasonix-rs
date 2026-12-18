/**
 * 会话组：多条 ChatSession 实例与当前选中，列表状态由会话快照派生
 * 设置与环境按会话组全局，所有会话共用一份
 */
import type {
	AgentEnvironment,
	AgentMessage,
	AgentSnapshot,
	ComposedPrompt,
	Usage,
} from '@rikka-agentjs/agent'

import { messageText } from './items'
import {
	CHAT_STORAGE_VERSION,
	type ChatSessionRecord,
	type ChatStorage,
	ChatStorageError,
	type ChatWorkspaceIndex,
	normalizeSessionRecord,
	normalizeWorkspaceIndex,
} from './persistence'
import type { ChatSession } from './session'
import {
	DEFAULT_REASONING_OPTIONS,
	settingsFromModel,
	settingsView,
	validateSettings,
} from './settings'
import type {
	ChatEnvironmentSource,
	ChatNotice,
	ChatReasoningOption,
	ChatSettings,
	ChatSettingsInput,
	ChatSettingsView,
	ChatSnapshot,
	SettingsIssue,
} from './types'

const TITLE_LIMIT = 40
const UNTITLED = '新会话'
const TITLE_SEGMENTER = new Intl.Segmenter(undefined, { granularity: 'grapheme' })
const EMPTY_SNAPSHOT: ChatWorkspaceSnapshot = { entries: [], activeId: null }

let counter = 0

function uid(): string {
	counter += 1
	return `ws_${counter.toString(36)}${Math.random().toString(36).slice(2, 6)}`
}

/** 首条用户消息压成单行，超出上限截断 */
function titleFromMessages(messages: readonly AgentMessage[]): string | null {
	const first = messages.find((message) => message.role === 'user')
	if (!first || first.role !== 'user') return null
	const text = messageText(first.content).replace(/\s+/g, ' ').trim()
	if (text === '') return null
	const graphemes = Array.from(TITLE_SEGMENTER.segment(text), (item) => item.segment)
	return graphemes.length > TITLE_LIMIT ? `${graphemes.slice(0, TITLE_LIMIT).join('')}…` : text
}

function compareEntries(a: WorkspaceEntry, b: WorkspaceEntry): number {
	return b.updatedAt - a.updatedAt || b.seq - a.seq
}

/** 消息落盘签名：条数、首末条 id 与累计用量，避免仅模型变化也重写记录 */
interface MessageSignature {
	count: number
	firstId: string | undefined
	lastId: string | undefined
	usage: Usage
}

function sameUsage(a: Usage, b: Usage): boolean {
	return (
		a.promptTokens === b.promptTokens &&
		a.completionTokens === b.completionTokens &&
		a.totalTokens === b.totalTokens &&
		a.cachedTokens === b.cachedTokens &&
		a.reasoningTokens === b.reasoningTokens
	)
}

function signatureOf(snapshot: AgentSnapshot): MessageSignature {
	const messages = snapshot.messages
	return {
		count: messages.length,
		firstId: messages[0]?.id,
		lastId: messages.at(-1)?.id,
		usage: { ...snapshot.usage },
	}
}

function signatureMatches(snapshot: AgentSnapshot, signature: MessageSignature): boolean {
	const messages = snapshot.messages
	return (
		messages.length === signature.count &&
		messages[0]?.id === signature.firstId &&
		messages.at(-1)?.id === signature.lastId &&
		sameUsage(snapshot.usage, signature.usage)
	)
}

function defaultSettingsView(): ChatSettingsView {
	return settingsView(settingsFromModel(null), null)
}

/** 去掉视图里的密钥标记，得到可交给工厂的设置 */
function settingsValue(view: ChatSettingsView): ChatSettings {
	const { hasApiKey: _hasApiKey, ...settings } = view
	return settings
}

export interface ChatWorkspaceCreateInput {
	/** 会话 id；宿主可用它隔离会话级资源 */
	id: string
	/** 会话组全局设置；首次创建且未配置时为 null，由工厂取默认 */
	settings: ChatSettings | null
	/** 恢复历史；工厂负责交给 Agent，累计用量按 usage 还原 */
	messages?: readonly AgentMessage[]
	usage?: Usage
}

/** 自动保存：默认在提供 storage 时开启，500ms 去抖 */
export interface ChatAutosaveOptions {
	enabled?: boolean
	debounceMs?: number
}

export interface ChatWorkspaceOptions {
	/** 宿主建会话：工具、提示词、插件与 transport 由工厂决定；同一会话组的环境应保持一致 */
	createSession: (input: ChatWorkspaceCreateInput) => ChatSession
	/** 会话组全局设置初值；不传时首个会话创建后从会话快照取 */
	settings?: ChatSettingsView
	/** 全局思考档位；默认内置 */
	reasoningOptions?: readonly ChatReasoningOption[]
	/** 全局密钥变更；应用带新密钥或清除时回调非空串/空串，供宿主持久化 */
	onApiKeyChange?: (apiKey: string) => void
	/** 标题推导；默认取首条用户消息前 40 个字符（按字素切分） */
	deriveTitle?: (messages: readonly AgentMessage[]) => string | null
	/** 没有用户消息且未命名时的标题，默认「新会话」 */
	untitledTitle?: string
	/** 会话存储；提供后由 hydrate() 恢复，idle 时自动保存 */
	storage?: ChatStorage
	/** 自动保存开关，默认 storage 存在时开启 */
	autosave?: boolean | ChatAutosaveOptions
	/** 存储读写失败；自动保存失败不会打断会话，由宿主提示或重试 */
	onStorageError?: (error: unknown) => void
}

export interface ChatWorkspaceCreateOptions {
	/** 指定标题；未给出 renamed 时非空标题视为用户锁定 */
	title?: string
	messages?: readonly AgentMessage[]
	usage?: Usage
	/** 是否立即选中，默认 true；没有选中时总是选中 */
	activate?: boolean
	/** 恢复时沿用原会话 id */
	id?: string
	/** 恢复时保持标题锁定状态，默认由 title 是否非空推导 */
	renamed?: boolean
	createdAt?: number
	updatedAt?: number
	unread?: boolean
}

export interface ChatWorkspaceEntry {
	id: string
	session: ChatSession
}

export interface ChatWorkspaceEntryView {
	id: string
	title: string
	status: 'idle' | 'running'
	/** 运行中或本地动作中 */
	busy: boolean
	unread: boolean
	error: boolean
	createdAt: number
	updatedAt: number
}

export interface ChatWorkspaceSnapshot {
	entries: readonly ChatWorkspaceEntryView[]
	activeId: string | null
}

/** 设置页可读状态；不绑定任何会话 */
export interface ChatWorkspaceSettingsSnapshot {
	settings: ChatSettingsView
	/** 任一会话忙 */
	busy: boolean
	reasoningOptions: readonly ChatReasoningOption[]
	notice: ChatNotice | null
}

interface ChatWorkspaceSettingsHost {
	read(): ChatWorkspaceSettingsSnapshot
	subscribe(listener: (snapshot: ChatWorkspaceSettingsSnapshot) => void): () => void
	apply(input: ChatSettingsInput): boolean
	reset(): void
	dismiss(): void
}

/** 会话组级设置入口，结构上同时满足设置面板的 target 契约 */
export class ChatWorkspaceSettings {
	private readonly host: ChatWorkspaceSettingsHost

	constructor(host: ChatWorkspaceSettingsHost) {
		this.host = host
	}

	get snapshot(): ChatWorkspaceSettingsSnapshot {
		return this.host.read()
	}

	subscribe(listener: (snapshot: ChatWorkspaceSettingsSnapshot) => void): () => void {
		return this.host.subscribe(listener)
	}

	applySettings(input: ChatSettingsInput = {}): boolean {
		return this.host.apply(input)
	}

	resetSettings(): void {
		this.host.reset()
	}

	dismissNotice(): void {
		this.host.dismiss()
	}
}

interface WorkspaceEntry extends ChatWorkspaceEntry {
	title: string
	/** 用户改过标题，不再跟随首条用户消息 */
	renamed: boolean
	createdAt: number
	updatedAt: number
	seq: number
	status: 'idle' | 'running'
	busy: boolean
	unread: boolean
	error: boolean
	unsubscribe: () => void
	/** 上次落盘的消息签名；与当前快照一致时跳过写入 */
	savedSignature: MessageSignature | null
	savedTitle: string | null
	savedRenamed: boolean | null
	savedUnread: boolean | null
}

export class ChatWorkspaceStore {
	readonly settings: ChatWorkspaceSettings
	/** 会话组级运行环境；取首个会话的 Agent 环境，不随选中会话切换 */
	readonly environment: ChatEnvironmentSource
	private readonly options: ChatWorkspaceOptions
	private readonly listeners = new Set<(snapshot: ChatWorkspaceSnapshot) => void>()
	private readonly settingsListeners = new Set<(snapshot: ChatWorkspaceSettingsSnapshot) => void>()
	private readonly environmentListeners = new Set<(environment: AgentEnvironment | null) => void>()
	private entries: WorkspaceEntry[] = []
	private current: string | null = null
	private cache: ChatWorkspaceSnapshot | null = null
	private settingsView: ChatSettingsView | null = null
	private settingsNotice: ChatNotice | null = null
	private settingsCache: ChatWorkspaceSettingsSnapshot | null = null
	private environmentCache: AgentEnvironment | null = null
	private environmentBase: AgentEnvironment | null = null
	private environmentPrompt: ComposedPrompt | null = null
	private seq = 0
	private clock = 0
	private disposed = false
	private readonly storage: ChatStorage | null
	private readonly autosave: { enabled: boolean; debounceMs: number }
	private readonly onStorageError?: (error: unknown) => void
	/** 存储已装载；装载前不自动保存，避免空会话覆盖磁盘 */
	private storageReady = false
	private hydrating: Promise<void> | null = null
	private readonly sessionTimers = new Map<string, ReturnType<typeof setTimeout>>()
	private indexTimer: ReturnType<typeof setTimeout> | null = null
	/** 串行化存储写入，避免同一会话的旧记录覆盖新记录 */
	private queue: Promise<void> = Promise.resolve()

	constructor(options: ChatWorkspaceOptions) {
		this.options = options
		this.settingsView = options.settings ? { ...options.settings } : null
		this.storage = options.storage ?? null
		this.onStorageError = options.onStorageError
		const autosave = options.autosave
		this.autosave =
			autosave === false
				? { enabled: false, debounceMs: 0 }
				: {
						enabled: typeof autosave === 'object' ? (autosave.enabled ?? true) : true,
						debounceMs:
							typeof autosave === 'object' ? Math.max(0, autosave.debounceMs ?? 500) : 500,
					}
		this.settings = new ChatWorkspaceSettings({
			read: () => this.settingsSnapshot(),
			subscribe: (listener) => this.subscribeSettings(listener),
			apply: (input) => this.applyWorkspaceSettings(input),
			reset: () => this.resetSettingsNotice(),
			dismiss: () => this.dismissSettingsNotice(),
		})
		this.environment = {
			getSnapshot: () => (this.disposed ? null : this.environmentCache),
			subscribe: (listener) => this.subscribeEnvironment(listener),
		}
	}

	get snapshot(): ChatWorkspaceSnapshot {
		if (this.disposed) return EMPTY_SNAPSHOT
		return (this.cache ??= this.build())
	}

	get activeId(): string | null {
		return this.disposed ? null : this.current
	}

	get activeSession(): ChatSession | null {
		if (this.disposed || this.current === null) return null
		return this.find(this.current)?.session ?? null
	}

	session(id: string): ChatSession | null {
		if (this.disposed) return null
		return this.find(id)?.session ?? null
	}

	/** 存储是否已装载；hydrate() 之前为 false */
	get ready(): boolean {
		return this.storageReady
	}

	/**
	 * 装载持久化会话
	 *
	 * 必须在创建会话或挂载 UI 之前调用；没有存储或没有记录时补一个空会话
	 * 版本或结构损坏会抛出，交给宿主决定是提示还是清空
	 */
	hydrate(): Promise<void> {
		if (this.disposed) return Promise.reject(new Error('ChatWorkspaceStore is disposed'))
		if (this.storageReady) return Promise.resolve()
		if (this.hydrating) return this.hydrating
		this.hydrating = this.restore().finally(() => {
			this.hydrating = null
		})
		return this.hydrating
	}

	/** 立即落盘所有待保存会话与索引；适合 pagehide / 退出前调用 */
	async flush(): Promise<void> {
		for (const timer of this.sessionTimers.values()) clearTimeout(timer)
		this.sessionTimers.clear()
		if (this.indexTimer) {
			clearTimeout(this.indexTimer)
			this.indexTimer = null
		}
		for (const entry of this.entries) this.persistSession(entry)
		this.persistIndex()
		await this.queue
	}

	subscribe(listener: (snapshot: ChatWorkspaceSnapshot) => void): () => void {
		if (this.disposed) return () => {}
		this.listeners.add(listener)
		return () => {
			this.listeners.delete(listener)
		}
	}

	create(options: ChatWorkspaceCreateOptions = {}): ChatWorkspaceEntry {
		const entry = this.createEntry(options)
		return { id: entry.id, session: entry.session }
	}

	private createEntry(options: ChatWorkspaceCreateOptions = {}): WorkspaceEntry {
		if (this.disposed) throw new Error('ChatWorkspaceStore is disposed')
		const id = options.id ?? uid()
		if (this.find(id)) throw new Error(`Duplicate chat session id: ${id}`)

		const settings = this.globalSettingsInput()
		const input: ChatWorkspaceCreateInput = { id, settings }
		if (options.messages) input.messages = options.messages
		if (options.usage) input.usage = options.usage

		const session = this.options.createSession(input)
		const agentSnapshot = session.agent.snapshot
		const explicit = options.title?.trim() ?? ''
		const title = explicit || this.deriveTitle(agentSnapshot.messages) || this.untitled
		const now = this.stamp()
		const createdAt = options.createdAt ?? now
		const updatedAt = options.updatedAt ?? now
		this.clock = Math.max(this.clock, createdAt, updatedAt)
		this.seq += 1
		const entry: WorkspaceEntry = {
			id,
			session,
			title,
			renamed: options.renamed ?? explicit !== '',
			createdAt,
			updatedAt,
			seq: this.seq,
			status: agentSnapshot.status,
			busy: agentSnapshot.status === 'running',
			unread: options.unread ?? false,
			error: agentSnapshot.error !== null,
			unsubscribe: () => {},
			savedSignature: null,
			savedTitle: null,
			savedRenamed: null,
			savedUnread: null,
		}
		entry.unsubscribe = session.subscribe((snapshot) => this.receive(entry, snapshot))
		this.entries.push(entry)
		if (options.activate !== false || this.current === null) this.current = entry.id
		if (this.settingsView === null) {
			this.settingsView = { ...session.snapshot.settings }
			this.invalidateSettings()
		}
		this.refreshEnvironment(true)
		this.invalidate()
		this.scheduleSession(entry)
		this.scheduleIndex()
		return entry
	}

	select(id: string): boolean {
		if (this.disposed) return false
		const entry = this.find(id)
		if (!entry) return false
		let changed = false
		if (this.current !== id) {
			this.current = id
			changed = true
		}
		if (entry.unread) {
			entry.unread = false
			changed = true
			this.scheduleSession(entry)
		}
		if (changed) {
			this.invalidate()
			this.scheduleIndex()
		}
		return true
	}

	rename(id: string, title: string): boolean {
		if (this.disposed) return false
		const entry = this.find(id)
		if (!entry) return false
		const text = title.trim()
		const renamed = text !== ''
		const next = renamed
			? text
			: this.deriveTitle(entry.session.agent.snapshot.messages) || this.untitled
		if (next !== entry.title || renamed !== entry.renamed) {
			entry.title = next
			entry.renamed = renamed
			this.invalidate()
			this.scheduleSession(entry)
		}
		return true
	}

	close(id: string): boolean {
		if (this.disposed) return false
		const entry = this.find(id)
		if (!entry) return false

		const sorted = this.sorted()
		const index = sorted.indexOf(entry)
		this.cancelSessionTimer(entry.id)
		entry.unsubscribe()
		entry.session.dispose()
		entry.session.agent.dispose()
		this.entries = this.entries.filter((item) => item !== entry)
		this.deleteRecord(entry.id)

		if (this.current === id) {
			const remaining = sorted.filter((item) => item !== entry)
			const next = remaining[index] ?? remaining[remaining.length - 1] ?? null
			this.current = next?.id ?? null
			if (next) next.unread = false
		}

		this.invalidateSettings()
		this.refreshEnvironment(true)
		this.invalidate()
		this.scheduleIndex()
		return true
	}

	dispose(): void {
		if (this.disposed) return
		this.disposed = true
		for (const timer of this.sessionTimers.values()) clearTimeout(timer)
		this.sessionTimers.clear()
		if (this.indexTimer) {
			clearTimeout(this.indexTimer)
			this.indexTimer = null
		}
		for (const entry of this.entries) {
			entry.unsubscribe()
			entry.session.dispose()
			entry.session.agent.dispose()
		}
		this.entries = []
		this.current = null
		this.listeners.clear()
		this.settingsListeners.clear()
		this.environmentListeners.clear()
		this.cache = null
		this.settingsCache = null
		this.settingsNotice = null
		this.environmentCache = null
		this.environmentBase = null
		this.environmentPrompt = null
	}

	private find(id: string): WorkspaceEntry | null {
		return this.entries.find((entry) => entry.id === id) ?? null
	}

	private sorted(): WorkspaceEntry[] {
		return [...this.entries].sort(compareEntries)
	}

	/** 单调递增时间戳，避免同毫秒内的新建与收尾排序抖动 */
	private stamp(): number {
		this.clock = Math.max(this.clock + 1, Date.now())
		return this.clock
	}

	private get untitled(): string {
		return this.options.untitledTitle ?? UNTITLED
	}

	private deriveTitle(messages: readonly AgentMessage[]): string | null {
		const derive = this.options.deriveTitle ?? titleFromMessages
		const text = derive(messages)?.trim()
		return text ? text : null
	}

	private globalSettingsInput(): ChatSettings | null {
		return this.settingsView ? settingsValue(this.settingsView) : null
	}

	private async restore(): Promise<void> {
		if (this.entries.length > 0) {
			throw new Error('hydrate() must be called before creating sessions')
		}
		const storage = this.storage
		if (!storage) {
			this.storageReady = true
			this.ensureSession()
			return
		}

		const rawIndex = await storage.readIndex()
		if (rawIndex === null) {
			this.storageReady = true
			this.ensureSession()
			return
		}

		const initialSettings = this.settingsView
		const index = this.parseIndex(rawIndex)
		let settings = index.settings
		if (settings) {
			const issue = validateSettings(settings)
			if (issue) {
				this.report(
					new ChatStorageError('format', `Chat workspace settings are unusable: ${issue.code}`)
				)
				settings = null
			}
		}
		// 索引没有可用设置时沿用宿主初值，不能把工厂配置清空
		this.settingsView = settings ? { ...settings, hasApiKey: false } : initialSettings

		const records: ChatSessionRecord[] = []
		for (const id of index.sessionIds) {
			let raw: unknown
			try {
				raw = await storage.readSession(id)
			} catch (error) {
				if (error instanceof ChatStorageError && error.code === 'version') throw error
				this.report(error)
				continue
			}
			if (raw === null) continue
			try {
				records.push(normalizeSessionRecord(raw))
			} catch (error) {
				if (error instanceof ChatStorageError && error.code === 'version') throw error
				this.report(error)
			}
		}

		records.sort((a, b) => a.updatedAt - b.updatedAt)
		try {
			for (const record of records) {
				const entry = this.createEntry({
					id: record.id,
					title: record.title,
					renamed: record.renamed,
					messages: record.messages,
					usage: record.usage,
					createdAt: record.createdAt,
					updatedAt: record.updatedAt,
					unread: record.unread,
					activate: false,
				})
				this.markSaved(entry, entry.session.agent.snapshot)
			}
		} catch (error) {
			this.rollbackRestore()
			throw error
		}

		this.storageReady = true
		if (index.activeId && this.find(index.activeId)) this.select(index.activeId)
		else if (this.entries.length > 0) this.select(this.sorted()[0].id)
		this.ensureSession()
		this.syncApiKey()
		this.scheduleIndex()
	}

	/** 索引设置结构损坏时丢掉 settings 重读，避免一条坏设置拖垮整库会话 */
	private parseIndex(rawIndex: ChatWorkspaceIndex): ChatWorkspaceIndex {
		try {
			return normalizeWorkspaceIndex(rawIndex)
		} catch (error) {
			if (!(error instanceof ChatStorageError) || error.code !== 'format') throw error
			let index: ChatWorkspaceIndex
			try {
				index = normalizeWorkspaceIndex({ ...rawIndex, settings: null })
			} catch {
				throw error
			}
			this.report(error)
			return index
		}
	}

	/** 装载中途失败时释放本轮已建会话，保持 entries 为空以便重新 hydrate */
	private rollbackRestore(): void {
		for (const entry of this.entries) {
			entry.unsubscribe()
			entry.session.dispose()
			entry.session.agent.dispose()
		}
		this.entries = []
		this.current = null
		this.refreshEnvironment(true)
		this.invalidate()
	}

	/** 没有会话时补一个空会话，保证 UI 始终有落点 */
	private ensureSession(): void {
		if (this.entries.length === 0) this.create()
	}

	/** 密钥不落盘，恢复后用宿主实际构建出的模型回填标记 */
	private syncApiKey(): void {
		if (!this.settingsView) return
		const session = this.current ? this.find(this.current)?.session : null
		const hasApiKey = session?.agent.snapshot.model?.hasApiKey ?? false
		if (hasApiKey === this.settingsView.hasApiKey) return
		this.settingsView = { ...this.settingsView, hasApiKey }
		this.invalidateSettings()
	}

	private scheduleSession(entry: WorkspaceEntry): void {
		if (!this.storage || !this.storageReady || !this.autosave.enabled || this.disposed) return
		if (!this.isDirty(entry)) return
		this.cancelSessionTimer(entry.id)
		const timer = setTimeout(() => {
			this.sessionTimers.delete(entry.id)
			this.persistSession(entry)
		}, this.autosave.debounceMs)
		this.sessionTimers.set(entry.id, timer)
	}

	private cancelSessionTimer(id: string): void {
		const timer = this.sessionTimers.get(id)
		if (!timer) return
		clearTimeout(timer)
		this.sessionTimers.delete(id)
	}

	private isDirty(entry: WorkspaceEntry): boolean {
		const snapshot = entry.session.agent.snapshot
		const signature = entry.savedSignature
		return (
			!signature ||
			!signatureMatches(snapshot, signature) ||
			entry.title !== entry.savedTitle ||
			entry.renamed !== entry.savedRenamed ||
			entry.unread !== entry.savedUnread
		)
	}

	/** 记录当前落盘状态，供脏检查跳过重复写入 */
	private markSaved(entry: WorkspaceEntry, snapshot: AgentSnapshot): void {
		entry.savedSignature = signatureOf(snapshot)
		entry.savedTitle = entry.title
		entry.savedRenamed = entry.renamed
		entry.savedUnread = entry.unread
	}

	private persistSession(entry: WorkspaceEntry): void {
		if (!this.storage || !this.storageReady || this.disposed) return
		const agentSnapshot = entry.session.agent.snapshot
		// 运行中的 messages 可能缺工具结果，等 idle 后再落盘
		if (agentSnapshot.status !== 'idle' || entry.session.busy) return
		if (!this.isDirty(entry)) return

		const storage = this.storage
		const record: ChatSessionRecord = {
			version: CHAT_STORAGE_VERSION,
			id: entry.id,
			title: entry.title,
			renamed: entry.renamed,
			createdAt: entry.createdAt,
			updatedAt: entry.updatedAt,
			unread: entry.unread,
			messages: [...agentSnapshot.messages],
			usage: { ...agentSnapshot.usage },
		}
		this.markSaved(entry, agentSnapshot)
		this.enqueue(async () => {
			try {
				await storage.writeSession(record)
			} catch (error) {
				// 写失败标记为脏，下次 flush 或状态变化时重试
				entry.savedSignature = null
				this.report(error)
			}
		})
	}

	private scheduleIndex(): void {
		if (!this.storage || !this.storageReady || !this.autosave.enabled || this.disposed) return
		if (this.indexTimer) clearTimeout(this.indexTimer)
		this.indexTimer = setTimeout(() => {
			this.indexTimer = null
			this.persistIndex()
		}, this.autosave.debounceMs)
	}

	private persistIndex(): void {
		if (!this.storage || !this.storageReady || this.disposed) return
		const storage = this.storage
		const index: ChatWorkspaceIndex = {
			version: CHAT_STORAGE_VERSION,
			activeId: this.current,
			settings: this.settingsView ? settingsValue(this.settingsView) : null,
			sessionIds: this.sorted().map((entry) => entry.id),
		}
		this.enqueue(() => storage.writeIndex(index))
	}

	private deleteRecord(id: string): void {
		if (!this.storage || !this.storageReady || this.disposed) return
		const storage = this.storage
		this.enqueue(() => storage.deleteSession(id))
	}

	private enqueue(task: () => Promise<void>): void {
		this.queue = this.queue.then(task).catch((error) => this.report(error))
	}

	private report(error: unknown): void {
		try {
			this.onStorageError?.(error)
		} catch {
			// 宿主错误回调异常不打断写入队列
		}
	}

	private settingsSnapshot(): ChatWorkspaceSettingsSnapshot {
		return (this.settingsCache ??= {
			settings: this.disposed
				? defaultSettingsView()
				: (this.settingsView ?? defaultSettingsView()),
			busy: !this.disposed && this.entries.some((entry) => entry.busy),
			reasoningOptions: this.options.reasoningOptions ?? DEFAULT_REASONING_OPTIONS,
			notice: this.disposed ? null : this.settingsNotice,
		})
	}

	private subscribeSettings(
		listener: (snapshot: ChatWorkspaceSettingsSnapshot) => void
	): () => void {
		if (this.disposed) return () => {}
		this.settingsListeners.add(listener)
		return () => {
			this.settingsListeners.delete(listener)
		}
	}

	private applyWorkspaceSettings(input: ChatSettingsInput): boolean {
		if (this.disposed) return false
		if (this.entries.some((entry) => entry.busy)) return false

		const { apiKey, ...patch } = input
		const current = this.settingsView ?? defaultSettingsView()
		const settings: ChatSettings = { ...settingsValue(current), ...patch }
		const issue = this.findIssue(settings, patch)
		if (issue) {
			this.settingsNotice = {
				code: 'invalid-settings',
				field: issue.field,
				reason: issue.code,
			}
			this.invalidateSettings()
			return false
		}

		let failed = false
		// 先对所有会话做能力位预检，避免只应用了一半
		for (const entry of this.entries) {
			if (entry.session.canApplySettings(input)) continue
			this.settingsNotice = {
				code: 'action-failed',
				detail: 'history is incompatible with the new capabilities; clear the chat first',
			}
			this.invalidateSettings()
			return false
		}
		for (const entry of this.entries) {
			if (!entry.session.applySettings(input)) failed = true
		}
		if (failed) {
			this.settingsNotice = { code: 'action-failed', detail: 'settings apply failed' }
			this.invalidateSettings()
			return false
		}

		const key = apiKey?.trim()
		if (key || apiKey === null) {
			try {
				this.options.onApiKeyChange?.(key ?? '')
			} catch {
				this.settingsNotice = { code: 'action-failed', detail: 'api key callback failed' }
				this.invalidateSettings()
				return false
			}
		}

		const keyed = Boolean(key) && (this.entries.length > 0 || Boolean(this.options.onApiKeyChange))
		let hasApiKey = current.hasApiKey
		if (apiKey === null) hasApiKey = false
		else if (key) hasApiKey = keyed || current.hasApiKey

		this.settingsView = { ...settings, hasApiKey }
		this.settingsNotice = null
		this.invalidateSettings()
		this.scheduleIndex()
		return true
	}

	/** 全局视图与各会话合并后的设置都先校验，避免应用到一半才发现不合法 */
	private findIssue(settings: ChatSettings, patch: Partial<ChatSettings>): SettingsIssue | null {
		const issue = validateSettings(settings)
		if (issue) return issue
		for (const entry of this.entries) {
			const session = { ...settingsValue(entry.session.snapshot.settings), ...patch }
			const sessionIssue = validateSettings(session)
			if (sessionIssue) return sessionIssue
		}
		return null
	}

	private resetSettingsNotice(): void {
		if (this.settingsNotice === null) return
		this.settingsNotice = null
		this.invalidateSettings()
	}

	private dismissSettingsNotice(): void {
		if (this.settingsNotice === null) return
		this.settingsNotice = null
		this.invalidateSettings()
	}

	/** 只处理派生字段，视图没变就不重建快照 */
	private receive(entry: WorkspaceEntry, snapshot: ChatSnapshot): void {
		if (this.disposed) return

		const status = snapshot.status
		const busy = snapshot.busy
		const error = snapshot.error !== null
		const title = entry.renamed
			? entry.title
			: this.deriveTitle(entry.session.agent.snapshot.messages) || this.untitled

		let unread = entry.unread
		if (entry.status === 'running' && status === 'idle' && this.current !== entry.id) unread = true

		const updatedAt = entry.status === status ? entry.updatedAt : this.stamp()
		const wasBusy = entry.busy
		const changed =
			title !== entry.title ||
			status !== entry.status ||
			busy !== entry.busy ||
			error !== entry.error ||
			unread !== entry.unread ||
			updatedAt !== entry.updatedAt

		entry.title = title
		entry.status = status
		entry.busy = busy
		entry.error = error
		entry.unread = unread
		entry.updatedAt = updatedAt

		this.refreshEnvironment(true)
		if (wasBusy !== busy) this.invalidateSettings()
		if (changed) this.invalidate()
		if (status === 'idle' && !busy) this.scheduleSession(entry)
	}

	/** 首个会话是会话组环境的稳定探针；工具、提示词与运行时由宿主工厂统一给出 */
	private refreshEnvironment(notify: boolean): void {
		if (this.disposed) return
		const base = this.entries[0]?.session.agent.snapshot.environment ?? null
		const prompt = base?.prompt ?? this.findPrompt()
		if (base === this.environmentBase && prompt === this.environmentPrompt) return
		this.environmentBase = base
		this.environmentPrompt = prompt
		this.environmentCache =
			base === null ? null : prompt && prompt !== base.prompt ? { ...base, prompt } : base
		if (!notify) return
		for (const listener of [...this.environmentListeners]) {
			try {
				listener(this.environmentCache)
			} catch {
				// 宿主回调异常不打断环境刷新
			}
		}
	}

	private findPrompt(): ComposedPrompt | null {
		for (const entry of this.entries) {
			const prompt = entry.session.agent.snapshot.environment.prompt
			if (prompt) return prompt
		}
		return null
	}

	private subscribeEnvironment(
		listener: (environment: AgentEnvironment | null) => void
	): () => void {
		if (this.disposed) return () => {}
		this.environmentListeners.add(listener)
		return () => {
			this.environmentListeners.delete(listener)
		}
	}

	private build(): ChatWorkspaceSnapshot {
		return {
			entries: this.sorted().map((entry) => ({
				id: entry.id,
				title: entry.title,
				status: entry.status,
				busy: entry.busy,
				unread: entry.unread,
				error: entry.error,
				createdAt: entry.createdAt,
				updatedAt: entry.updatedAt,
			})),
			activeId: this.current,
		}
	}

	private invalidate(): void {
		if (this.disposed) return
		this.cache = null
		if (this.listeners.size === 0) return
		const snapshot = this.snapshot
		for (const listener of [...this.listeners]) {
			try {
				listener(snapshot)
			} catch {
				// 宿主回调异常不打断会话组推进
			}
		}
	}

	private invalidateSettings(): void {
		if (this.disposed) return
		this.settingsCache = null
		if (this.settingsListeners.size === 0) return
		const snapshot = this.settingsSnapshot()
		for (const listener of [...this.settingsListeners]) {
			try {
				listener(snapshot)
			} catch {
				// 宿主回调异常不打断设置推进
			}
		}
	}
}
