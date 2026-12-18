import {
	Agent,
	type AgentMessage,
	type LLMConfig,
	type ModelCapabilities,
} from '@rikka-agentjs/agent'
import { afterEach, describe, expect, it, vi } from 'vitest'

import { ChatSession } from './session'
import type { ChatAttachment, ChatSessionOptions } from './types'

const CAPABILITIES: ModelCapabilities = {
	tools: true,
	streaming: true,
	reasoning: true,
	namedToolChoice: true,
	contextWindow: 128_000,
	vision: true,
}

const agents: Agent[] = []
const sessions: ChatSession[] = []

function parseBody(init?: RequestInit): Record<string, any> {
	const raw = init?.body
	if (typeof raw !== 'string') return {}
	try {
		return JSON.parse(raw) as Record<string, any>
	} catch {
		return {}
	}
}

function createAgent(options: {
	replies?: string[]
	capabilities?: Partial<ModelCapabilities>
	initialMessages?: AgentMessage[]
} = {}) {
	const bodies: Record<string, any>[] = []
	const replies = options.replies ?? ['reply']
	let index = 0
	const fetchMock = vi.fn<typeof fetch>(async (_input, init) => {
		bodies.push(parseBody(init))
		const reply = replies[Math.min(index, replies.length - 1)]
		index += 1
		return new Response(
			JSON.stringify({
				choices: [{ finish_reason: 'stop', message: { content: reply } }],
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
			capabilities: { ...CAPABILITIES, ...options.capabilities },
			retry: { maxRetries: 0 },
		},
		stream: false,
		...(options.initialMessages ? { initialMessages: options.initialMessages } : {}),
	})
	agents.push(agent)
	return { agent, bodies }
}

function createSession(
	agent: Agent,
	options: Omit<ChatSessionOptions, 'agent'> = {}
): ChatSession {
	const session = new ChatSession({ agent, ...options })
	sessions.push(session)
	return session
}

function imageFile(name = 'a.png'): File {
	return new File([new Uint8Array([1, 2, 3])], name, { type: 'image/png' })
}

function attachment(id = 'img_1'): ChatAttachment {
	return {
		id,
		name: `${id}.png`,
		url: `data:image/png;base64,${id}`,
		mimeType: 'image/png',
		size: 3,
	}
}

function history(turns: number): AgentMessage[] {
	return Array.from({ length: turns }, (_, i) => [
		{ id: `u${i}`, role: 'user' as const, content: `question ${i}`, createdAt: i * 2 },
		{ id: `a${i}`, role: 'assistant' as const, content: `answer ${i}`, createdAt: i * 2 + 1 },
	]).flat()
}

function lastUserContent(body: Record<string, any>): unknown {
	const messages = body.messages as Record<string, unknown>[]
	return messages.filter((message) => message.role === 'user').at(-1)?.content
}

afterEach(() => {
	for (const session of sessions) session.dispose()
	sessions.length = 0
	for (const agent of agents) agent.dispose()
	agents.length = 0
	vi.restoreAllMocks()
})

describe('初始快照', () => {
	it('空会话的默认状态', () => {
		const { agent } = createAgent()
		const session = createSession(agent)
		const snapshot = session.snapshot

		expect(snapshot.empty).toBe(true)
		expect(snapshot.items).toEqual([])
		expect(snapshot.canSubmit).toBe(false)
		expect(snapshot.canRegenerate).toBe(false)
		expect(snapshot.canAttachImages).toBe(true)
		expect(snapshot.settings).toMatchObject({
			baseURL: 'https://api.test/v1',
			model: 'test-model',
			vision: true,
			hasApiKey: true,
		})
		expect(snapshot.settingsDirty).toBe(false)
	})

	it('携带 Agent 环境，压缩变更后同步', () => {
		const { agent } = createAgent()
		const session = createSession(agent)

		expect(session.snapshot.environment).toBe(agent.environment)
		expect(session.snapshot.environment).toMatchObject({
			presentation: 'native',
			code: null,
			tools: [],
		})

		agent.setCompression({ threshold: 0.5, keepRecentTurns: 3 })

		expect(session.snapshot.environment).toBe(agent.environment)
		expect(session.snapshot.environment.runtime.compression).toEqual({
			threshold: 0.5,
			keepRecentTurns: 3,
		})
	})

	it('vision 关闭时不允许加图', () => {
		const { agent } = createAgent({ capabilities: { vision: false } })
		const session = createSession(agent)

		expect(session.snapshot.canAttachImages).toBe(false)
	})
})

describe('草稿与附件', () => {
	it('空白文本不能提交', () => {
		const { agent } = createAgent()
		const session = createSession(agent)

		session.setDraft('   ')
		expect(session.snapshot.canSubmit).toBe(false)

		session.setDraft('你好')
		expect(session.snapshot.canSubmit).toBe(true)

		session.clearDraft()
		expect(session.snapshot.draft.text).toBe('')
	})

	it('读取附件并限制数量与类型', async () => {
		const { agent } = createAgent()
		const session = createSession(agent, {
			maxAttachments: 1,
			readAttachment: async () => attachment(),
		})

		expect(await session.addImages([imageFile()])).toBe(1)
		expect(session.snapshot.draft.attachments).toHaveLength(1)
		expect(session.snapshot.canSubmit).toBe(false)

		expect(await session.addImages([imageFile('b.png')])).toBe(0)
		expect(session.snapshot.notice).toEqual({
			code: 'attachment-rejected',
			reason: 'count',
		})

		session.removeImage('img_1')
		expect(session.snapshot.draft.attachments).toEqual([])
	})

	it('拒绝非图片文件', async () => {
		const { agent } = createAgent()
		const session = createSession(agent)

		const added = await session.addImages([new File(['x'], 'a.txt', { type: 'text/plain' })])

		expect(added).toBe(0)
		expect(session.snapshot.notice).toMatchObject({
			code: 'attachment-rejected',
			reason: 'type',
			detail: 'a.txt',
		})
	})

	it('读取失败给出提示', async () => {
		const { agent } = createAgent()
		const session = createSession(agent, {
			readAttachment: async () => {
				throw new Error('disk gone')
			},
		})

		expect(await session.addImages([imageFile()])).toBe(0)
		expect(session.snapshot.notice).toEqual({
			code: 'attachment-failed',
			detail: 'disk gone',
		})
	})
})

describe('发送与历史', () => {
	it('提交后清空草稿并写入消息', async () => {
		const { agent } = createAgent({ replies: ['收到'] })
		const session = createSession(agent)
		session.setDraft('你好')

		const result = await session.submit()

		expect(result).toEqual({ stopReason: 'completed', message: '收到' })
		expect(session.snapshot.draft.text).toBe('')
		expect(session.snapshot.items.map((item) => item.kind)).toEqual(['user', 'assistant'])
		expect(session.snapshot.canRegenerate).toBe(true)
	})

	it('图片作为 image part 发送', async () => {
		const { agent, bodies } = createAgent()
		const session = createSession(agent, {
			readAttachment: async () => attachment('img_9'),
		})
		await session.addImages([imageFile()])
		session.setDraft('看图')

		await session.submit()

		const content = lastUserContent(bodies[0]) as Record<string, unknown>[]
		expect(content[0]).toEqual({ type: 'text', text: '看图' })
		expect(content[1]).toMatchObject({ type: 'image_url' })
		expect(JSON.stringify(content[1])).toContain('img_9')
	})

	it('vision 关闭时带图提交被拦下', async () => {
		const { agent, bodies } = createAgent({ capabilities: { vision: false } })
		const session = createSession(agent, { readAttachment: async () => attachment() })
		await session.addImages([imageFile()])
		session.setDraft('看图')

		expect(await session.submit()).toBeNull()
		expect(bodies).toHaveLength(0)
		expect(session.snapshot.draft.text).toBe('看图')
	})

	it('发送失败回填草稿并提示', async () => {
		const { agent } = createAgent()
		const session = createSession(agent)
		agent.dispose()
		session.setDraft('留着')

		expect(await session.submit()).toBeNull()
		expect(session.snapshot.draft.text).toBe('留着')
		expect(session.snapshot.notice).toMatchObject({ code: 'action-failed' })
	})

	it('编辑后重发会截断历史', async () => {
		const { agent, bodies } = createAgent({ replies: ['one', 'two'] })
		const session = createSession(agent)
		session.setDraft('first')
		await session.submit()
		const userId = (agent.snapshot.messages[0] as Extract<AgentMessage, { role: 'user' }>).id

		await session.editAndResend(userId, 'second')

		expect(agent.snapshot.messages).toHaveLength(2)
		expect(lastUserContent(bodies[1])).toBe('second')
	})

	it('回填原消息图片并在编辑后带图重发', async () => {
		const imageURL = 'data:image/png;base64,abc'
		const { agent, bodies } = createAgent({
			initialMessages: [
				{
					id: 'u1',
					role: 'user',
					content: [
						{ type: 'text', text: '看图' },
						{ type: 'image', url: imageURL },
					],
					createdAt: 0,
				},
				{ id: 'a1', role: 'assistant', content: '收到', createdAt: 1 },
			],
		})
		const session = createSession(agent)

		expect(session.restoreDraft('u1')).toBe(true)
		expect(session.snapshot.draft.text).toBe('看图')
		expect(session.snapshot.draft.attachments).toEqual([
			expect.objectContaining({ url: imageURL, mimeType: 'image/png' }),
		])

		await session.editAndResend('u1', '再看')

		const content = lastUserContent(bodies[0]) as Record<string, unknown>[]
		expect(content[0]).toEqual({ type: 'text', text: '再看' })
		expect(content[1]).toMatchObject({ type: 'image_url' })
		expect(JSON.stringify(content[1])).toContain(imageURL)
	})

	it('restoreDraft 拒绝非用户消息', () => {
		const { agent } = createAgent({ initialMessages: history(1) })
		const session = createSession(agent)

		expect(session.restoreDraft('a0')).toBe(false)
		expect(session.snapshot.draft.text).toBe('')
	})

	it('重新生成复用最后一条用户消息', async () => {
		const { agent, bodies } = createAgent({ replies: ['one', 'two'] })
		const session = createSession(agent)
		session.setDraft('hi')
		await session.submit()

		const result = await session.regenerate()

		expect(result?.message).toBe('two')
		expect(bodies).toHaveLength(2)
		expect(lastUserContent(bodies[1])).toBe('hi')
	})

	it('reset 清空消息与草稿', async () => {
		const { agent } = createAgent()
		const session = createSession(agent)
		expect(session.snapshot.canClear).toBe(false)
		session.setDraft('hi')
		await session.submit()
		session.setDraft('draft')

		expect(session.snapshot.canClear).toBe(true)
		session.reset()

		expect(agent.snapshot.messages).toEqual([])
		expect(session.snapshot.draft.text).toBe('')
		expect(session.snapshot.empty).toBe(true)
		expect(session.snapshot.canClear).toBe(false)
	})
})

describe('压缩', () => {
	it('强制压缩后可读结果，没有可压缩轮次时给提示', async () => {
		const { agent } = createAgent({ replies: ['summary'], initialMessages: history(3) })
		const session = createSession(agent)

		expect(session.snapshot.canCompress).toBe(true)
		const result = await session.compress()

		expect(result?.changed).toBe(true)
		expect(session.snapshot.items[0].kind).toBe('summary')
		expect(session.snapshot.notice).toBeNull()

		const again = await session.compress()

		expect(again?.changed).toBe(false)
		expect(session.snapshot.notice).toEqual({ code: 'compress-empty' })
	})

	it('压缩期间禁止提交', async () => {
		const { agent } = createAgent({ initialMessages: history(3) })
		const session = createSession(agent)

		const running = session.compress()

		expect(session.snapshot.busy).toBe(true)
		expect(session.snapshot.canStop).toBe(false)
		expect(await session.submit()).toBeNull()
		await running
	})
})

describe('设置', () => {
	it('修改后标记 dirty，应用后同步到模型', () => {
		const { agent } = createAgent()
		const session = createSession(agent)

		session.updateSettings({ model: 'next-model', baseURL: 'https://next.test/v1' })

		expect(session.snapshot.settingsDirty).toBe(true)
		expect(session.snapshot.settings.model).toBe('next-model')

		expect(session.applySettings()).toBe(true)
		expect(agent.snapshot.model?.model).toBe('next-model')
		expect(session.snapshot.settingsDirty).toBe(false)
		expect(session.snapshot.notice).toBeNull()
	})

	it('同地址换模型或能力位时原地更新，保留密钥', () => {
		const { agent } = createAgent()
		const session = createSession(agent)

		session.updateSettings({ model: 'next-model', streaming: false })

		expect(session.applySettings()).toBe(true)
		expect(agent.snapshot.model?.model).toBe('next-model')
		expect(agent.snapshot.model?.capabilities.streaming).toBe(false)
		expect(agent.snapshot.model?.hasApiKey).toBe(true)
	})

	it('应用设置时保留未暴露的生成参数', () => {
		const { agent } = createAgent()
		agent.setGeneration({ topP: 0.9, temperature: 0.2 })
		const session = createSession(agent)

		session.updateSettings({ maxTokens: 64 })
		expect(session.applySettings()).toBe(true)

		expect(agent.snapshot.model?.generation).toEqual({
			temperature: 0.2,
			maxTokens: 64,
			topP: 0.9,
		})
	})

	it('仅改思考档位时不重建 transport', () => {
		const { agent } = createAgent()
		const buildLLM = vi.fn()
		const session = createSession(agent, { buildLLM })

		session.updateSettings({ reasoning: 'high' })
		expect(session.applySettings()).toBe(true)

		expect(buildLLM).not.toHaveBeenCalled()
		expect(agent.snapshot.model?.reasoning).toBe('high')
	})

	it('自定义 buildLLM 接管配置与密钥', () => {
		const { agent } = createAgent()
		const buildLLM = vi.fn(
			(): LLMConfig => ({
				baseURL: 'https://custom.test/v1',
				model: 'custom',
				apiKey: 'sk-custom',
				capabilities: { ...CAPABILITIES, contextWindow: 4096 },
			})
		)
		const session = createSession(agent, { buildLLM })

		expect(
			session.applySettings({
				baseURL: 'https://next.test/v1',
				model: 'next',
				apiKey: 'sk-new',
			})
		).toBe(true)

		expect(buildLLM).toHaveBeenCalledWith(
			expect.objectContaining({ baseURL: 'https://next.test/v1', model: 'next' }),
			'sk-new'
		)
		expect(agent.snapshot.model?.baseURL).toBe('https://custom.test/v1')
	})

	it('未填新密钥时回落到宿主的 getApiKey', () => {
		const { agent } = createAgent()
		const buildLLM = vi.fn(
			(_settings: unknown, apiKey?: string): LLMConfig => ({
				baseURL: 'https://next.test/v1',
				model: 'next',
				...(apiKey ? { apiKey } : {}),
				capabilities: { ...CAPABILITIES },
			})
		)
		const session = createSession(agent, { buildLLM, getApiKey: () => 'sk-stored' })

		session.applySettings({ baseURL: 'https://next.test/v1', model: 'next' })

		expect(buildLLM).toHaveBeenCalledWith(expect.anything(), 'sk-stored')
		expect(agent.snapshot.model?.hasApiKey).toBe(true)
	})

	it('apiKey 为 null 时清除当前密钥', () => {
		const { agent } = createAgent()
		const onApiKeyChange = vi.fn()
		const session = createSession(agent, { onApiKeyChange })

		expect(session.applySettings({ apiKey: null })).toBe(true)

		expect(agent.snapshot.model?.hasApiKey).toBe(false)
		expect(onApiKeyChange).toHaveBeenCalledWith('')
	})

	it('换地址且 apiKey 为 null 时不回落到 getApiKey', () => {
		const { agent } = createAgent()
		const getApiKey = vi.fn(() => 'sk-stored')
		const session = createSession(agent, { getApiKey })

		expect(
			session.applySettings({
				baseURL: 'https://next.test/v1',
				model: 'next',
				apiKey: null,
			})
		).toBe(true)

		expect(getApiKey).not.toHaveBeenCalled()
		expect(agent.snapshot.model?.hasApiKey).toBe(false)
	})

	it('非法设置不应用', () => {
		const { agent } = createAgent()
		const session = createSession(agent)

		session.updateSettings({ baseURL: 'not-a-url' })

		expect(session.applySettings()).toBe(false)
		expect(agent.snapshot.model?.baseURL).toBe('https://api.test/v1')
		expect(session.snapshot.notice).toEqual({
			code: 'invalid-settings',
			field: 'baseURL',
			reason: 'baseURL-invalid',
		})
	})

	it('非法设置时输入新密钥也不应用', () => {
		const { agent } = createAgent()
		const session = createSession(agent)

		session.updateSettings({ model: '' })

		expect(session.applySettings({ apiKey: 'sk-x' })).toBe(false)
		expect(session.snapshot.notice).toMatchObject({ code: 'invalid-settings', field: 'model' })
	})

	it('修正非法字段后清掉校验提示', () => {
		const { agent } = createAgent()
		const session = createSession(agent)

		session.updateSettings({ baseURL: 'not-a-url' })
		expect(session.applySettings()).toBe(false)

		session.updateSettings({ baseURL: 'https://next.test/v1' })

		expect(session.snapshot.notice).toBeNull()
	})

	it('放弃修改同时清掉校验提示', () => {
		const { agent } = createAgent()
		const session = createSession(agent)
		session.updateSettings({ model: '' })
		session.applySettings()

		session.resetSettings()

		expect(session.snapshot.notice).toBeNull()
		expect(session.snapshot.settings.model).toBe('test-model')
	})

	it('放弃修改回到模型状态', () => {
		const { agent } = createAgent()
		const session = createSession(agent)
		session.updateSettings({ model: 'draft' })

		session.resetSettings()

		expect(session.snapshot.settingsDirty).toBe(false)
		expect(session.snapshot.settings.model).toBe('test-model')
	})
})
