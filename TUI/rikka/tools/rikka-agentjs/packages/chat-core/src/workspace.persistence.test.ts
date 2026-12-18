import { Agent, type AgentMessage, type Usage } from '@rikka-agentjs/agent'
import { afterEach, describe, expect, it, vi } from 'vitest'

import type { ChatSessionRecord, ChatStorage, ChatWorkspaceIndex } from './persistence'
import { CHAT_STORAGE_VERSION, MemoryChatStorage } from './persistence'
import { ChatSession } from './session'
import { settingsToCapabilities } from './settings'
import type { ChatSettings } from './types'
import { ChatWorkspaceStore } from './workspace'
import type { ChatWorkspaceCreateInput, ChatWorkspaceOptions } from './workspace'

const CAPABILITIES = {
	tools: true,
	streaming: true,
	reasoning: false,
	namedToolChoice: true,
	contextWindow: 8192,
	vision: false,
	replayReasoning: false,
}

const SETTINGS: ChatSettings = {
	baseURL: 'https://api.test/v1',
	model: 'test-model',
	reasoning: '',
	contextWindow: 8192,
	tools: true,
	streaming: true,
	vision: false,
	reasoningSupported: false,
	namedToolChoice: true,
	replayReasoning: false,
}

const HOST_SETTINGS: ChatSettings = {
	...SETTINGS,
	baseURL: 'https://host.test/v1',
	model: 'host-model',
}

const HOST_SETTINGS_VIEW = { ...HOST_SETTINGS, hasApiKey: false }

const MESSAGES: AgentMessage[] = [
	{ id: 'u1', role: 'user', content: '第一句', createdAt: 1 },
	{ id: 'a1', role: 'assistant', content: '回复', createdAt: 2 },
]

const USAGE: Usage = { promptTokens: 3, completionTokens: 2, totalTokens: 5 }

const stores: ChatWorkspaceStore[] = []

afterEach(() => {
	for (const store of stores.splice(0)) store.dispose()
})

function response(): Response {
	return new Response(
		JSON.stringify({
			choices: [{ finish_reason: 'stop', message: { content: 'reply' } }],
			usage: { prompt_tokens: 3, completion_tokens: 2, total_tokens: 5 },
		}),
		{ status: 200, headers: { 'Content-Type': 'application/json' } }
	)
}

interface SetupOptions extends Partial<Omit<ChatWorkspaceOptions, 'createSession'>> {
	fetch?: typeof fetch
}

function setup(storage: ChatStorage | undefined, options: SetupOptions = {}) {
	const inputs: ChatWorkspaceCreateInput[] = []
	const sessions: ChatSession[] = []
	const fetchMock = options.fetch ?? (async () => response())
	const store = new ChatWorkspaceStore({
		storage,
		...options,
		createSession: (input) => {
			inputs.push(input)
			const capabilities = input.settings ? settingsToCapabilities(input.settings) : CAPABILITIES
			const agent = new Agent({
				llm: {
					baseURL: input.settings?.baseURL ?? 'https://api.test/v1',
					model: input.settings?.model ?? 'test-model',
					apiKey: 'sk-test',
					customFetch: fetchMock,
					capabilities,
					retry: { maxRetries: 0 },
				},
				stream: false,
			})
			if (input.messages && input.messages.length > 0) {
				agent.replaceMessages([...input.messages], input.usage ? { usage: input.usage } : {})
			}
			const session = new ChatSession({ agent })
			sessions.push(session)
			return session
		},
	})
	stores.push(store)
	return { store, inputs, sessions }
}

function indexOf(activeId: string | null, sessionIds: string[]): ChatWorkspaceIndex {
	return { version: CHAT_STORAGE_VERSION, activeId, settings: SETTINGS, sessionIds }
}

function recordOf(id: string, overrides: Partial<ChatSessionRecord> = {}): ChatSessionRecord {
	return {
		version: CHAT_STORAGE_VERSION,
		id,
		title: id,
		renamed: false,
		createdAt: 1,
		updatedAt: 2,
		unread: false,
		messages: MESSAGES,
		usage: USAGE,
		...overrides,
	}
}

describe('hydrate', () => {
	it('空存储补一个空会话并落盘索引与记录', async () => {
		const storage = new MemoryChatStorage()
		const { store } = setup(storage, { autosave: { debounceMs: 0 } })

		await store.hydrate()

		expect(store.ready).toBe(true)
		expect(store.snapshot.entries).toHaveLength(1)
		await store.flush()

		const index = await storage.readIndex()
		expect(index?.sessionIds).toEqual([store.activeId])
		const record = await storage.readSession(store.activeId!)
		expect(record?.messages).toEqual([])
	})

	it('按 updatedAt 倒序恢复会话、选中、未读、消息与用量', async () => {
		const storage = new MemoryChatStorage()
		const older = recordOf('a', {
			title: '旧会话',
			renamed: true,
			createdAt: 10,
			updatedAt: 100,
			unread: true,
			messages: [
				{ id: 'u1', role: 'user', content: '第一句', createdAt: 10 },
				{ id: 'a1', role: 'assistant', content: '回复', createdAt: 11 },
			],
		})
		const newer = recordOf('b', { title: '第二个', createdAt: 20, updatedAt: 200, messages: [] })
		await storage.writeIndex(indexOf('b', ['a', 'b']))
		await storage.writeSession(older)
		await storage.writeSession(newer)

		const { store, inputs } = setup(storage)
		await store.hydrate()

		expect(store.snapshot.entries.map((entry) => entry.id)).toEqual(['b', 'a'])
		expect(store.activeId).toBe('b')
		expect(store.snapshot.entries[0]).toMatchObject({ title: '第二个', unread: false })
		expect(store.snapshot.entries[1]).toMatchObject({ title: '旧会话', unread: true })
		expect(store.session('a')!.agent.snapshot.messages).toEqual(older.messages)
		expect(store.session('a')!.agent.snapshot.usage).toEqual(USAGE)
		expect(inputs.map((input) => input.id)).toEqual(['a', 'b'])
		expect(inputs[1].settings).toEqual(SETTINGS)
	})

	it('恢复后标题锁定与未锁定都按记录还原', async () => {
		const storage = new MemoryChatStorage()
		await storage.writeIndex(indexOf('a', ['a']))
		await storage.writeSession(recordOf('a', { title: '固定标题', renamed: true }))

		const { store } = setup(storage)
		await store.hydrate()

		expect(store.snapshot.entries[0].title).toBe('固定标题')
	})

	it('版本不符时拒绝装载且不创建会话', async () => {
		const storage = new MemoryChatStorage()
		await storage.writeIndex({ ...indexOf(null, []), version: 2 as never })

		const { store } = setup(storage)
		await expect(store.hydrate()).rejects.toMatchObject({ code: 'version' })
		expect(store.snapshot.entries).toHaveLength(0)
		expect(store.ready).toBe(false)
	})

	it('设置不可用时丢弃设置并继续恢复会话', async () => {
		const storage = new MemoryChatStorage()
		await storage.writeIndex({ ...indexOf('a', ['a']), settings: { ...SETTINGS, baseURL: '' } })
		await storage.writeSession(recordOf('a'))
		const onStorageError = vi.fn()

		const { store } = setup(storage, { onStorageError })
		await store.hydrate()

		expect(onStorageError).toHaveBeenCalledTimes(1)
		expect(store.ready).toBe(true)
		expect(store.snapshot.entries.map((entry) => entry.id)).toEqual(['a'])
		expect(store.settings.snapshot.settings.baseURL).toBe(SETTINGS.baseURL)
	})

	it('索引 settings 结构损坏时保留宿主设置并继续恢复会话', async () => {
		const storage = new MemoryChatStorage()
		await storage.writeIndex({
			...indexOf('a', ['a']),
			settings: { baseURL: '' } as never,
		})
		await storage.writeSession(recordOf('a'))
		const onStorageError = vi.fn()

		const { store, inputs } = setup(storage, { settings: HOST_SETTINGS_VIEW, onStorageError })
		await store.hydrate()

		expect(onStorageError).toHaveBeenCalledTimes(1)
		expect(store.ready).toBe(true)
		expect(store.snapshot.entries.map((entry) => entry.id)).toEqual(['a'])
		expect(inputs[0].settings).toEqual(HOST_SETTINGS)
	})

	it('索引 settings 缺失时保留宿主设置', async () => {
		const storage = new MemoryChatStorage()
		await storage.writeIndex({ ...indexOf('a', ['a']), settings: null })
		await storage.writeSession(recordOf('a'))

		const { store, inputs } = setup(storage, { settings: HOST_SETTINGS_VIEW })
		await store.hydrate()

		expect(inputs[0].settings).toEqual(HOST_SETTINGS)
		expect(store.settings.snapshot.settings.baseURL).toBe(HOST_SETTINGS.baseURL)
	})

	it('hydrate 必须在创建会话之前', async () => {
		const storage = new MemoryChatStorage()
		const { store } = setup(storage)
		store.create()
		await expect(store.hydrate()).rejects.toThrowError(/before creating sessions/)
	})
})

describe('autosave', () => {
	it('空闲时保存消息与用量，运行中跳过', async () => {
		const storage = new MemoryChatStorage()
		let release: () => void = () => {}
		const held = new Promise<void>((resolve) => {
			release = resolve
		})
		const fetchMock = vi.fn(async () => {
			await held
			return response()
		})
		const { store } = setup(storage, { fetch: fetchMock, autosave: { debounceMs: 0 } })
		await store.hydrate()
		const id = store.activeId!
		const session = store.activeSession!
		await store.flush()
		expect((await storage.readSession(id))?.messages).toEqual([])

		const turn = session.agent.send('hi')
		await new Promise((resolve) => setTimeout(resolve, 0))
		expect(session.agent.snapshot.status).toBe('running')
		await store.flush()

		const running = await storage.readSession(id)
		expect(running?.messages).toEqual([])
		expect(running?.updatedAt).toBeLessThan(store.snapshot.entries[0].updatedAt)

		release()
		await turn
		await store.flush()

		const done = await storage.readSession(id)
		expect(done?.messages.map((message) => message.role)).toEqual(['user', 'assistant'])
		expect(done?.usage).toEqual(USAGE)
	})

	it('重命名与关闭分别写标题、删记录', async () => {
		const storage = new MemoryChatStorage()
		const { store } = setup(storage, { autosave: { debounceMs: 0 } })
		await store.hydrate()
		const first = store.activeId!
		const second = store.create({ activate: false }).id
		await store.flush()

		store.rename(first, '固定标题')
		await store.flush()
		expect(await storage.readSession(first)).toMatchObject({ title: '固定标题', renamed: true })

		store.close(first)
		await store.flush()
		expect(await storage.readSession(first)).toBeNull()
		const index = await storage.readIndex()
		expect(index?.sessionIds).toEqual([second])
		expect(index?.activeId).toBe(second)
	})

	it('选中清未读并落盘', async () => {
		const storage = new MemoryChatStorage()
		const { store } = setup(storage, { autosave: { debounceMs: 0 } })
		await store.hydrate()
		const second = store.create({ activate: false, unread: true }).id
		await store.flush()
		expect((await storage.readSession(second))?.unread).toBe(true)

		store.select(second)
		await store.flush()
		expect((await storage.readSession(second))?.unread).toBe(false)
	})

	it('设置写入索引且不包含密钥', async () => {
		const storage = new MemoryChatStorage()
		const { store } = setup(storage)
		await store.hydrate()
		await store.flush()

		const applied = store.settings.applySettings({
			baseURL: 'https://api.test/v1',
			model: 'test-model',
			contextWindow: 8192,
			apiKey: 'sk-secret',
		})
		expect(applied).toBe(true)
		await store.flush()

		const index = await storage.readIndex()
		expect(index?.settings).toMatchObject({ baseURL: 'https://api.test/v1', model: 'test-model' })
		expect(JSON.stringify(index)).not.toContain('sk-secret')
	})

	it('恢复全局设置，密钥标记由宿主模型决定', async () => {
		const storage = new MemoryChatStorage()
		await storage.writeIndex(indexOf('a', ['a']))
		await storage.writeSession(recordOf('a'))

		const { store } = setup(storage)
		await store.hydrate()
		expect(store.settings.snapshot.settings).toMatchObject({
			baseURL: 'https://api.test/v1',
			model: 'test-model',
			hasApiKey: true,
		})
	})

	it('写失败通过 onStorageError 上报，不阻断会话', async () => {
		const storage: ChatStorage = {
			async readIndex() {
				return null
			},
			async writeIndex() {
				throw new Error('quota')
			},
			async readSession() {
				return null
			},
			async writeSession() {
				throw new Error('quota')
			},
			async deleteSession() {},
		}
		const onStorageError = vi.fn()
		const { store } = setup(storage, { onStorageError })
		await store.hydrate()
		await store.flush()

		expect(onStorageError).toHaveBeenCalled()
		expect(store.snapshot.entries).toHaveLength(1)
	})
})

describe('create 恢复字段', () => {
	it('接受 id、时间与未读', () => {
		const { store } = setup(undefined)
		const created = store.create({
			id: 'custom',
			title: '自定义',
			createdAt: 10,
			updatedAt: 20,
			unread: true,
			activate: false,
		})

		expect(created.id).toBe('custom')
		expect(store.snapshot.entries[0]).toMatchObject({
			id: 'custom',
			title: '自定义',
			createdAt: 10,
			updatedAt: 20,
			unread: true,
		})
	})

	it('重复 id 拒绝创建', () => {
		const { store } = setup(undefined)
		store.create({ id: 'same' })
		expect(() => store.create({ id: 'same' })).toThrowError(/Duplicate/)
	})
})
