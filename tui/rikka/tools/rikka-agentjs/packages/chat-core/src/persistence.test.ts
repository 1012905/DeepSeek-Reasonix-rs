import type { AgentMessage } from '@rikka-agentjs/agent'
import { describe, expect, it } from 'vitest'

import {
	CHAT_STORAGE_VERSION,
	ChatStorageError,
	MemoryChatStorage,
	createIndexedDBChatStorage,
	createLocalStorageChatStorage,
	normalizeSessionRecord,
	normalizeWorkspaceIndex,
} from './persistence'
import type { ChatSessionRecord, ChatWorkspaceIndex } from './persistence'
import type { ChatSettings } from './types'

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

const MESSAGES: AgentMessage[] = [
	{ id: 'u1', role: 'user', content: '你好', createdAt: 1 },
	{ id: 'a1', role: 'assistant', content: '在', createdAt: 2 },
]

function record(overrides: Partial<ChatSessionRecord> = {}): ChatSessionRecord {
	return {
		version: CHAT_STORAGE_VERSION,
		id: 's1',
		title: '会话',
		renamed: false,
		createdAt: 1,
		updatedAt: 2,
		unread: false,
		messages: MESSAGES,
		usage: { promptTokens: 3, completionTokens: 2, totalTokens: 5 },
		...overrides,
	}
}

class FakeStorage implements Storage {
	private readonly values = new Map<string, string>()

	get length(): number {
		return this.values.size
	}

	clear(): void {
		this.values.clear()
	}

	getItem(key: string): string | null {
		return this.values.get(key) ?? null
	}

	key(index: number): string | null {
		return [...this.values.keys()][index] ?? null
	}

	removeItem(key: string): void {
		this.values.delete(key)
	}

	setItem(key: string, value: string): void {
		this.values.set(key, value)
	}
}

describe('MemoryChatStorage', () => {
	it('索引与会话记录往返', async () => {
		const storage = new MemoryChatStorage()
		const index: ChatWorkspaceIndex = {
			version: CHAT_STORAGE_VERSION,
			activeId: 's1',
			settings: SETTINGS,
			sessionIds: ['s1'],
		}
		const session = record()

		await storage.writeIndex(index)
		await storage.writeSession(session)

		expect(await storage.readIndex()).toEqual(index)
		expect(await storage.readSession('s1')).toEqual(session)

		await storage.deleteSession('s1')
		expect(await storage.readSession('s1')).toBeNull()
	})

	it('读出的是副本', async () => {
		const storage = new MemoryChatStorage()
		await storage.writeSession(record())

		const first = await storage.readSession('s1')
		first!.title = 'changed'

		expect((await storage.readSession('s1'))!.title).toBe('会话')
	})
})

describe('createLocalStorageChatStorage', () => {
	it('索引与会话分开存，删除只动会话键', async () => {
		const fake = new FakeStorage()
		const storage = createLocalStorageChatStorage({ storage: fake, keyPrefix: 'test' })
		const index: ChatWorkspaceIndex = {
			version: CHAT_STORAGE_VERSION,
			activeId: 's1',
			settings: SETTINGS,
			sessionIds: ['s1'],
		}

		await storage.writeIndex(index)
		await storage.writeSession(record())

		expect(await storage.readIndex()).toEqual(index)
		expect(await storage.readSession('s1')).toEqual(record())

		await storage.deleteSession('s1')
		expect(await storage.readSession('s1')).toBeNull()
		expect(await storage.readIndex()).toEqual(index)
	})

	it('损坏的 JSON 报格式错误', async () => {
		const fake = new FakeStorage()
		fake.setItem('test:index', '{')
		const storage = createLocalStorageChatStorage({ storage: fake, keyPrefix: 'test' })

		await expect(storage.readIndex()).rejects.toBeInstanceOf(ChatStorageError)
		await expect(storage.readIndex()).rejects.toMatchObject({ code: 'format' })
	})

	it('没有 localStorage 时报不可用', () => {
		expect(() => createLocalStorageChatStorage()).toThrowError(ChatStorageError)
	})

	it('没有 IndexedDB 时报不可用', () => {
		expect(() => createIndexedDBChatStorage()).toThrowError(ChatStorageError)
	})
})

describe('校验', () => {
	it('索引版本不符抛出 version', () => {
		expect(() =>
			normalizeWorkspaceIndex({
				version: 2,
				activeId: null,
				settings: null,
				sessionIds: [],
			})
		).toThrowError(ChatStorageError)
		try {
			normalizeWorkspaceIndex({ version: 2, activeId: null, settings: null, sessionIds: [] })
		} catch (error) {
			expect((error as ChatStorageError).code).toBe('version')
		}
	})

	it('索引去掉重复会话 id 并复制设置', () => {
		const index = normalizeWorkspaceIndex({
			version: CHAT_STORAGE_VERSION,
			activeId: 's1',
			settings: SETTINGS,
			sessionIds: ['s1', 's1', 's2'],
		})
		expect(index.sessionIds).toEqual(['s1', 's2'])
		expect(index.settings).toEqual(SETTINGS)
	})

	it('索引 settings 结构不符按格式错误处理', () => {
		expect(() =>
			normalizeWorkspaceIndex({
				version: CHAT_STORAGE_VERSION,
				activeId: null,
				settings: { baseURL: 1 },
				sessionIds: [],
			})
		).toThrowError(/invalid settings/)
	})

	it('会话记录校验消息结构', () => {
		const parsed = normalizeSessionRecord(record())
		expect(parsed.messages).toEqual(MESSAGES)
		expect(parsed.usage.totalTokens).toBe(5)

		expect(() =>
			normalizeSessionRecord(
				record({ messages: [{ id: 'u1', role: 'user' }] as unknown as AgentMessage[] })
			)
		).toThrowError(/invalid messages/)
	})

	it('会话记录保留图片与思考字段', () => {
		const parsed = normalizeSessionRecord(
			record({
				messages: [
					{
						id: 'u1',
						role: 'user',
						content: [
							{ type: 'text', text: '看图' },
							{ type: 'image', url: 'data:image/png;base64,xx', mimeType: 'image/png' },
						],
						createdAt: 1,
					},
					{
						id: 'a1',
						role: 'assistant',
						content: null,
						reasoning: '想一想',
						toolCalls: [{ id: 'c1', name: 'read', arguments: '{}' }],
						createdAt: 2,
					},
				],
			})
		)
		expect(parsed.messages[0].role).toBe('user')
		expect(parsed.messages[1]).toMatchObject({ reasoning: '想一想', toolCalls: [{ id: 'c1' }] })
	})
})
