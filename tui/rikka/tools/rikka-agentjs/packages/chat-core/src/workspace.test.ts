import { Agent, type AgentMessage, type ModelCapabilities } from '@rikka-agentjs/agent'
import { afterEach, describe, expect, it, vi } from 'vitest'

import { ChatSession } from './session'
import { settingsFromModel } from './settings'
import { ChatWorkspaceStore } from './workspace'
import type {
	ChatWorkspaceCreateInput,
	ChatWorkspaceEntryView,
	ChatWorkspaceOptions,
} from './workspace'

const CAPABILITIES: ModelCapabilities = {
	tools: true,
	streaming: true,
	reasoning: true,
	namedToolChoice: true,
	contextWindow: 8192,
	vision: true,
}

const stores: ChatWorkspaceStore[] = []

interface AgentHarness {
	agent: Agent
	hold: () => void
	release: () => void
	respondWith: (status: number) => void
}

interface Setup {
	store: ChatWorkspaceStore
	inputs: ChatWorkspaceCreateInput[]
	sessions: ChatSession[]
	harnesses: AgentHarness[]
}

function createAgentHarness(initialMessages?: readonly AgentMessage[]): AgentHarness {
	const waiting: (() => void)[] = []
	let held = false
	let status = 200

	const fetchMock = vi.fn<typeof fetch>(async () => {
		if (held) await new Promise<void>((resolve) => waiting.push(resolve))
		if (status !== 200) {
			return new Response(JSON.stringify({ error: { message: 'boom' } }), {
				status,
				headers: { 'Content-Type': 'application/json' },
			})
		}
		return new Response(
			JSON.stringify({
				choices: [{ finish_reason: 'stop', message: { content: 'reply' } }],
				usage: { prompt_tokens: 3, completion_tokens: 2, total_tokens: 5 },
			}),
			{ status: 200, headers: { 'Content-Type': 'application/json' } }
		)
	})

	const agent = new Agent({
		llm: {
			baseURL: 'https://api.test/v1',
			model: 'test-model',
			apiKey: 'sk-test',
			customFetch: fetchMock,
			capabilities: CAPABILITIES,
			retry: { maxRetries: 0 },
		},
		stream: false,
		...(initialMessages ? { initialMessages: [...initialMessages] } : {}),
	})

	return {
		agent,
		hold: () => {
			held = true
		},
		release: () => {
			held = false
			for (const resolve of waiting.splice(0)) resolve()
		},
		respondWith: (next) => {
			status = next
		},
	}
}

function setup(options: Omit<ChatWorkspaceOptions, 'createSession'> = {}): Setup {
	const inputs: ChatWorkspaceCreateInput[] = []
	const sessions: ChatSession[] = []
	const harnesses: AgentHarness[] = []

	const createSession = (input: ChatWorkspaceCreateInput): ChatSession => {
		inputs.push(input)
		const harness = createAgentHarness(input.messages)
		const session = new ChatSession({ agent: harness.agent })
		harnesses.push(harness)
		sessions.push(session)
		return session
	}

	const store = new ChatWorkspaceStore({ createSession, ...options })
	stores.push(store)
	return { store, inputs, sessions, harnesses }
}

function viewOf(store: ChatWorkspaceStore, id: string): ChatWorkspaceEntryView {
	const entry = store.snapshot.entries.find((item) => item.id === id)
	if (!entry) throw new Error(`missing entry: ${id}`)
	return entry
}

function userMessage(text: string, id = 'u1'): AgentMessage {
	return { id, role: 'user', content: text, createdAt: 1 }
}

async function flush(times = 2): Promise<void> {
	for (let i = 0; i < times; i += 1) await Promise.resolve()
}

afterEach(() => {
	while (stores.length > 0) stores.pop()?.dispose()
	vi.restoreAllMocks()
})

describe('ChatWorkspaceStore', () => {
	it('创建会话并选中', () => {
		const { store, inputs, harnesses } = setup()
		expect(store.snapshot).toEqual({ entries: [], activeId: null })

		const entry = store.create()

		expect(inputs[0]?.id).toBe(entry.id)
		expect(inputs[0]?.settings).toBeNull()
		expect(store.activeId).toBe(entry.id)
		expect(store.activeSession).toBe(entry.session)
		expect(store.session(entry.id)).toBe(entry.session)
		expect(harnesses[0].agent.snapshot.messages).toEqual([])
		expect(viewOf(store, entry.id)).toMatchObject({
			title: '新会话',
			status: 'idle',
			busy: false,
			unread: false,
			error: false,
		})
	})

	it('首个会话建立全局设置，后续会话复用', () => {
		const { store, inputs, harnesses } = setup()
		store.create()

		const seeded = settingsFromModel(harnesses[0].agent.snapshot.model)
		expect(store.settings.snapshot.settings).toMatchObject(seeded)

		store.create()

		expect(inputs[1]?.settings).toEqual(seeded)
	})

	it('会话内改模型不回写全局设置', () => {
		const { store, inputs, harnesses } = setup()
		store.create()
		const { hasApiKey: _hasApiKey, ...seeded } = store.settings.snapshot.settings

		harnesses[0].agent.setLLM({
			baseURL: 'https://chat-only.test/v1',
			model: 'chat-only',
			apiKey: 'sk-chat',
			capabilities: CAPABILITIES,
		})
		store.create()

		expect(inputs[1]?.settings).toEqual(seeded)
	})

	it('初始全局设置直接交给工厂', () => {
		const settings = {
			...settingsFromModel(null),
			baseURL: 'https://seed.test/v1',
			model: 'seed-model',
		}
		const { store, inputs } = setup({ settings: { ...settings, hasApiKey: true } })

		store.create()

		expect(inputs[0]?.settings).toEqual(settings)
	})

	it('全局设置应用到所有会话', () => {
		const { store, harnesses } = setup()
		store.create()
		store.create({ activate: false })
		const next = {
			...settingsFromModel(null),
			baseURL: 'https://next.test/v1',
			model: 'next-model',
		}

		expect(store.settings.applySettings({ ...next, apiKey: 'sk-next' })).toBe(true)

		expect(store.settings.snapshot.settings).toMatchObject({ ...next, hasApiKey: true })
		for (const harness of harnesses) {
			expect(harness.agent.snapshot.model?.baseURL).toBe(next.baseURL)
			expect(harness.agent.snapshot.model?.model).toBe(next.model)
		}
	})

	it('环境取首个会话，不随选中会话切换', () => {
		const { store, harnesses } = setup()
		const first = store.create()
		const second = store.create({ activate: false })
		const environment = store.environment.getSnapshot()

		expect(environment).toBe(harnesses[0].agent.environment)

		store.select(second.id)
		expect(store.environment.getSnapshot()).toBe(environment)

		store.select(first.id)
		expect(store.environment.getSnapshot()).toBe(environment)
	})

	it('首个会话环境变化同步到会话组环境', () => {
		const { store, harnesses } = setup()
		store.create()
		store.create({ activate: false })
		const before = store.environment.getSnapshot()

		harnesses[0].agent.setCompression({ threshold: 0.6, keepRecentTurns: 3 })
		const after = store.environment.getSnapshot()

		expect(after).not.toBe(before)
		expect(after?.runtime.compression).toEqual({ threshold: 0.6, keepRecentTurns: 3 })
	})

	it('没有会话时也能先保存全局设置', () => {
		const onApiKeyChange = vi.fn()
		const settings = {
			...settingsFromModel(null),
			baseURL: 'https://before.test/v1',
			model: 'before-model',
		}
		const { store, inputs } = setup({ onApiKeyChange })

		expect(store.settings.applySettings({ ...settings, apiKey: 'sk-before' })).toBe(true)

		store.create()

		expect(inputs[0]?.settings).toEqual(settings)
		expect(onApiKeyChange).toHaveBeenCalledWith('sk-before')
		expect(store.settings.snapshot.settings.hasApiKey).toBe(true)
	})

	it('任一会话忙时不能应用全局设置', async () => {
		const { store, sessions, harnesses } = setup()
		store.create()
		store.create({ activate: false })
		harnesses[0].hold()
		const turn = sessions[0].agent.send('hi')
		await flush()

		expect(store.settings.snapshot.busy).toBe(true)
		expect(
			store.settings.applySettings({
				...settingsFromModel(null),
				baseURL: 'https://next.test/v1',
				model: 'next-model',
			})
		).toBe(false)

		harnesses[0].release()
		await turn
		expect(store.settings.snapshot.busy).toBe(false)
	})

	it('非法设置写入提示并可清除', () => {
		const { store } = setup()

		expect(store.settings.applySettings({ baseURL: 'not-a-url' })).toBe(false)
		expect(store.settings.snapshot.notice).toMatchObject({
			code: 'invalid-settings',
			field: 'baseURL',
		})

		store.settings.resetSettings()
		expect(store.settings.snapshot.notice).toBeNull()
	})

	it('没有选中时忽略 activate false', () => {
		const { store } = setup()
		const first = store.create({ activate: false })
		expect(store.activeId).toBe(first.id)

		store.create({ activate: false })
		expect(store.activeId).toBe(first.id)

		const third = store.create()
		expect(store.activeId).toBe(third.id)
	})

	it('自定义未命名标题', () => {
		const { store } = setup({ untitledTitle: 'New chat' })
		const entry = store.create()
		expect(viewOf(store, entry.id).title).toBe('New chat')
	})

	it('初始消息推导标题', () => {
		const { store } = setup()
		const entry = store.create({ messages: [userMessage('  你好\n世界  ')] })
		expect(viewOf(store, entry.id).title).toBe('你好 世界')
	})

	it('自动标题按码点截断', () => {
		const { store } = setup()
		const entry = store.create({ messages: [userMessage('字'.repeat(60))] })
		expect(viewOf(store, entry.id).title).toBe(`${'字'.repeat(40)}…`)
	})

	it('自动标题跟随首条消息，重命名后锁定', async () => {
		const { store, sessions } = setup()
		const entry = store.create()
		expect(viewOf(store, entry.id).title).toBe('新会话')

		await sessions[0].agent.send('第一句话')
		expect(viewOf(store, entry.id).title).toBe('第一句话')

		store.rename(entry.id, '  固定标题  ')
		expect(viewOf(store, entry.id).title).toBe('固定标题')

		await sessions[0].agent.send('第二句')
		expect(viewOf(store, entry.id).title).toBe('固定标题')

		store.rename(entry.id, '   ')
		expect(viewOf(store, entry.id).title).toBe('第一句话')

		sessions[0].reset()
		expect(viewOf(store, entry.id).title).toBe('新会话')
	})

	it('后台会话收尾置未读并升到首位', async () => {
		const { store, sessions, harnesses } = setup()
		const a = store.create()
		const b = store.create({ activate: false })
		expect(store.activeId).toBe(a.id)

		harnesses[0].hold()
		const turn = sessions[0].agent.send('hi')
		await flush()
		expect(viewOf(store, a.id).status).toBe('running')

		store.select(b.id)
		harnesses[0].release()
		await turn

		expect(viewOf(store, a.id).status).toBe('idle')
		expect(viewOf(store, a.id).unread).toBe(true)
		expect(store.snapshot.entries[0].id).toBe(a.id)

		store.select(a.id)
		expect(viewOf(store, a.id).unread).toBe(false)
	})

	it('失败回合置错误并算未读', async () => {
		const { store, sessions, harnesses } = setup()
		const a = store.create()
		store.create()
		harnesses[0].respondWith(500)
		sessions[0].setDraft('boom')

		expect(await sessions[0].submit()).toMatchObject({ stopReason: 'error' })

		const view = viewOf(store, a.id)
		expect(view.error).toBe(true)
		expect(view.unread).toBe(true)
	})

	it('关闭会话成对释放并选中相邻', () => {
		const { store } = setup()
		const first = store.create()
		const second = store.create({ activate: false })
		const third = store.create()
		expect(store.activeId).toBe(third.id)

		const sessionDispose = vi.spyOn(third.session, 'dispose')
		const agentDispose = vi.spyOn(third.session.agent, 'dispose')

		expect(store.close(third.id)).toBe(true)
		expect(sessionDispose).toHaveBeenCalledTimes(1)
		expect(agentDispose).toHaveBeenCalledTimes(1)
		expect(store.activeId).toBe(second.id)

		expect(store.close(second.id)).toBe(true)
		expect(store.activeId).toBe(first.id)

		expect(store.close(first.id)).toBe(true)
		expect(store.activeId).toBeNull()
		expect(store.snapshot.entries).toEqual([])
	})

	it('透传恢复参数', () => {
		const { store, inputs } = setup()
		const messages = [userMessage('旧消息')]
		const usage = { promptTokens: 1, completionTokens: 2, totalTokens: 3 }

		store.create({ messages, usage })

		expect(inputs[0]?.messages).toEqual(messages)
		expect(inputs[0]?.usage).toEqual(usage)
	})

	it('未知 id 返回 false', () => {
		const { store } = setup()
		expect(store.select('missing')).toBe(false)
		expect(store.rename('missing', 'x')).toBe(false)
		expect(store.close('missing')).toBe(false)
	})

	it('创建与选中通知订阅者', () => {
		const { store } = setup()
		const listener = vi.fn()
		store.subscribe(listener)

		const first = store.create()
		store.create()
		expect(listener).toHaveBeenCalledTimes(2)

		store.select(first.id)
		expect(listener).toHaveBeenCalledTimes(3)
	})

	it('销毁释放所有会话且不可再用', () => {
		const { store, sessions } = setup()
		store.create()
		store.create()
		const sessionDispose = vi.spyOn(sessions[0], 'dispose')
		const agentDispose = vi.spyOn(sessions[0].agent, 'dispose')
		const listener = vi.fn()
		store.subscribe(listener)

		store.dispose()

		expect(sessionDispose).toHaveBeenCalledTimes(1)
		expect(agentDispose).toHaveBeenCalledTimes(1)
		expect(store.snapshot).toEqual({ entries: [], activeId: null })
		expect(store.activeId).toBeNull()
		expect(() => store.create()).toThrow('ChatWorkspaceStore is disposed')
		expect(listener).not.toHaveBeenCalled()
	})
})
