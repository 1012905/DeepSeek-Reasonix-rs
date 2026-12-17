import { type AgentConfig, type AgentMessage, tool } from '@rikka-agentjs/agent'
import { ChatWorkspaceStore } from '@rikka-agentjs/chat-core'
import { act, createElement } from 'react'
import { afterEach, describe, expect, it } from 'vitest'
import * as z from 'zod/v4'

import { ChatPanel } from './ChatPanel'
import {
	type ModelCatalog,
	ModelCatalogStore,
	createCatalogModel,
	createCatalogProvider,
} from './modelCatalog'
import {
	button,
	click,
	createSession,
	createWorkspace,
	flush,
	memoryStorage,
	mount,
	pressEnter,
	rightClick,
	sessionButton,
	textarea,
	type as typeText,
} from './testUtils'

const cleanups: (() => Promise<void> | void)[] = []

async function setup(
	options: Parameters<typeof createSession>[0] = {},
	catalog?: ModelCatalog,
	fetchImpl?: typeof fetch
) {
	const harness = createSession(options)
	const modelCatalog = new ModelCatalogStore(memoryStorage())
	if (catalog) modelCatalog.save(catalog)
	const view = await mount(
		createElement(ChatPanel, { session: harness.session, modelCatalog, fetchImpl })
	)
	cleanups.push(async () => {
		await view.unmount()
		harness.session.dispose()
		harness.agent.dispose()
	})
	return { ...harness, ...view, modelCatalog }
}

async function setupWorkspace(
	options: Parameters<typeof createWorkspace>[0] = {},
	catalog?: ModelCatalog
) {
	const harness = createWorkspace(options)
	const modelCatalog = new ModelCatalogStore(memoryStorage())
	if (catalog) modelCatalog.save(catalog)
	const view = await mount(createElement(ChatPanel, { workspace: harness.workspace, modelCatalog }))
	cleanups.push(async () => {
		await view.unmount()
		harness.workspace.dispose()
	})
	return { ...harness, ...view, modelCatalog }
}

afterEach(async () => {
	while (cleanups.length > 0) await cleanups.pop()?.()
})

function testCatalog(reasoningLevels: string[] = ['none', 'low', 'medium', 'high']): ModelCatalog {
	const provider = createCatalogProvider('api.test')
	provider.baseURL = 'https://api.test/v1'
	const model = createCatalogModel('test-model')
	model.contextWindow = 8192
	model.image = true
	model.reasoningLevels = reasoningLevels
	provider.models.push(model)
	return { providers: [provider], activeProviderId: null, activeModelId: null }
}

const history: AgentMessage[] = [
	{ id: 'u1', role: 'user', content: '旧问题', createdAt: 1 },
	{ id: 'a1', role: 'assistant', content: '旧回答', reasoning: '先想一下', createdAt: 2 },
]

const tools = {
	read: tool({
		description: 'Read a file',
		readOnly: true,
		inputSchema: z.object({ path: z.string() }),
		execute: async () => ({ content: 'file body' }),
	}),
	write: tool({
		description: 'Write a file',
		destructive: true,
		inputSchema: z.object({ path: z.string() }),
		execute: async () => ({ content: 'written' }),
	}),
}

const codeRuntime: NonNullable<AgentConfig['codeRuntime']> = {
	language: 'javascript',
	isolation: 'inline',
	retainsState: false,
	constraints: {
		timeoutMs: 30_000,
		maxProgramBytes: 128 * 1024,
		limits: { maxToolCalls: 200, maxOutputBytes: 64 * 1024, maxValueBytes: 256 * 1024 },
	},
	run: async () => ({ output: [] }),
	dispose: async () => {},
}

function dispatchKey(node: HTMLTextAreaElement, init: KeyboardEventInit): void {
	node.dispatchEvent(new KeyboardEvent('keydown', { bubbles: true, cancelable: true, ...init }))
}

function pasteImage(node: HTMLTextAreaElement, file: File): void {
	const event = new Event('paste', { bubbles: true, cancelable: true })
	Object.defineProperty(event, 'clipboardData', {
		value: { files: [file], items: [], getData: () => '' },
	})
	node.dispatchEvent(event)
}

describe('ChatPanel 基础结构', () => {
	it('渲染头部、空态与输入框下方的上下文占用', async () => {
		const { container } = await setup()

		expect(container.textContent).toContain('对话')
		expect(container.textContent).toContain('test-model')
		expect(container.textContent).toContain('还没有消息')
		expect(container.querySelector('[role="log"]')).not.toBeNull()

		const head = container.querySelector('.rk-chat__head')!
		const foot = container.querySelector('.rk-chat__foot')!
		expect(head.querySelector('.rk-chat__context')).toBeNull()
		expect(head.querySelector('.rk-chat__head-action')).not.toBeNull()
		const meter = foot.querySelector('.rk-chat__context')
		expect(meter).not.toBeNull()
		const children = Array.from(meter?.children ?? [])
		expect(children[0]?.classList.contains('rk-chat__context-action')).toBe(true)
		expect(children[1]?.classList.contains('rk-chat__context-label')).toBe(true)
	})

	it('Enter 发送并清空输入', async () => {
		const { container, agent } = await setup({ replies: ['收到'] })

		typeText(textarea(container), '你好')
		await flush(1)
		await pressEnter(textarea(container))
		await flush(3)

		expect(agent.snapshot.messages).toHaveLength(2)
		expect(container.textContent).toContain('收到')
		expect(textarea(container).value).toBe('')
	})

	it('清空对话回到空态并退出编辑', async () => {
		const { container, agent } = await setup({ initialMessages: history })

		await click(button(container, '编辑'))
		await flush(1)
		typeText(textarea(container), '改了一半')
		await flush(1)

		await click(button(container, '清空'))
		await flush(1)

		expect(agent.snapshot.messages).toEqual([])
		expect(container.textContent).toContain('还没有消息')
		expect(container.textContent).not.toContain('编辑后重发')
		expect(textarea(container).value).toBe('')
		expect(button(container, '清空').disabled).toBe(true)
	})

	it('Shift + Enter 不发送', async () => {
		const { container, agent } = await setup()

		typeText(textarea(container), '第一行')
		await flush(1)
		dispatchKey(textarea(container), { key: 'Enter', shiftKey: true })
		await flush(1)

		expect(agent.snapshot.messages).toHaveLength(0)
	})

	it('思考过程默认收起但内容可读', async () => {
		const { container } = await setup({ initialMessages: history })

		const details = container.querySelector('details.rk-chat__reasoning')

		expect(details).not.toBeNull()
		expect(details?.hasAttribute('open')).toBe(false)
		expect(details?.textContent).toContain('先想一下')
	})

	it('助手正文按 Markdown 渲染，用户消息与思考保持原文', async () => {
		const markdown = [
			'## 结构',
			'',
			'**加粗**',
			'',
			'| 列 | 值 |',
			'| --- | --- |',
			'| a | 1 |',
		].join('\n')
		const { container } = await setup({
			initialMessages: [
				{ id: 'u1', role: 'user', content: '**用户原文**', createdAt: 1 },
				{
					id: 'a1',
					role: 'assistant',
					content: markdown,
					reasoning: '**先想**',
					createdAt: 2,
				},
			],
		})

		const user = container.querySelector('.rk-chat__msg[data-role="user"]')
		const assistant = container.querySelector('.rk-chat__msg[data-role="assistant"]')

		expect(user?.textContent).toContain('**用户原文**')
		expect(user?.querySelector('strong')).toBeNull()
		expect(assistant?.querySelector('h2')?.textContent).toBe('结构')
		expect(assistant?.querySelector('strong')?.textContent).toBe('加粗')
		expect(assistant?.querySelector('table')).not.toBeNull()

		const reasoning = assistant?.querySelector('details.rk-chat__reasoning')
		expect(reasoning?.querySelector('pre')?.textContent).toContain('**先想**')
		expect(reasoning?.querySelector('strong')).toBeNull()
	})

	it('工具调用显示名称、参数与结果状态', async () => {
		const { container } = await setup({
			initialMessages: [
				{ id: 'u1', role: 'user', content: '读文件', createdAt: 1 },
				{
					id: 'a1',
					role: 'assistant',
					content: null,
					toolCalls: [{ id: 'c1', name: 'read', arguments: '{"path":"a"}' }],
					createdAt: 2,
				},
				{ id: 't1', role: 'tool', toolCallId: 'c1', content: 'file body', createdAt: 3 },
			],
		})

		const tool = container.querySelector('.rk-chat__tool')

		expect(tool?.getAttribute('data-state')).toBe('done')
		expect(tool?.textContent).toContain('read')
		expect(tool?.textContent).toContain('{"path":"a"}')
		expect(tool?.textContent).toContain('完成')
		expect(tool?.textContent).toContain('file body')
	})

	it('粘贴图片加入附件', async () => {
		const { container, session } = await setup()

		await act(async () => {
			pasteImage(textarea(container), new File(['png'], 'paste.png', { type: 'image/png' }))
		})
		await flush(2)

		expect(session.snapshot.draft.attachments).toHaveLength(1)
		expect(container.querySelector('.rk-chat__attachment-image')).not.toBeNull()
	})

	it('vision 关闭时忽略粘贴图片', async () => {
		const { container, session } = await setup({ capabilities: { vision: false } })

		await act(async () => {
			pasteImage(textarea(container), new File(['png'], 'paste.png', { type: 'image/png' }))
		})
		await flush(2)

		expect(session.snapshot.draft.attachments).toHaveLength(0)
	})
})

describe('ChatPanel 环境', () => {
	it('打开环境页并展示工具与运行参数', async () => {
		const { container } = await setup({ tools })

		await click(button(container, '环境'))
		const text = container.textContent ?? ''

		expect(container.querySelector('.rk-chat__env')).not.toBeNull()
		expect(text).toContain('运行环境')
		expect(text).toContain('模型可见')
		expect(text).toContain('read')
		expect(text).toContain('Read a file')
		expect(text).toContain('只读')
		expect(text).toContain('write')
		expect(text).toContain('破坏性')
		expect(text).toContain('单轮最大步数')
		expect(text).not.toContain('代码执行环境')
		expect(text).toContain('首次请求后显示')
		expect(text).not.toContain('接口地址')
		expect(text).not.toContain('上下文窗口')
		expect(text).not.toContain('密钥')
	})

	it('code 呈现区分模型可见与代码内可调用', async () => {
		const { container } = await setup({ tools, presentation: 'code', codeRuntime })

		await click(button(container, '环境'))
		const text = container.textContent ?? ''

		expect(text).toContain('代码执行')
		expect(text).toContain('run_code')
		expect(text).toContain('代码内可调用')
		expect(text).toContain('inline')
		expect(text).toContain('30 s')
		expect(text).toContain('128 KB')
		expect(text).toContain('200')
	})

	it('请求后展示系统提示词分段', async () => {
		const { container } = await setup({ replies: ['收到'] })

		await click(button(container, '环境'))
		expect(container.textContent).toContain('首次请求后显示')
		await click(button(container, '返回'))

		typeText(textarea(container), '你好')
		await flush(1)
		await pressEnter(textarea(container))
		await flush(3)
		await click(button(container, '环境'))

		expect(container.textContent).toContain('最近一次请求')
		expect(container.querySelector('.rk-chat__env-prompt')).not.toBeNull()
		expect(container.textContent).toContain('base')
	})

	it('环境与设置互斥', async () => {
		const { container } = await setup()

		await click(button(container, '设置'))
		expect(container.querySelector('.rk-chat__settings')).not.toBeNull()

		await click(button(container, '环境'))
		expect(container.querySelector('.rk-chat__env')).not.toBeNull()
		expect(container.querySelector('.rk-chat__settings')).toBeNull()

		await click(button(container, '设置'))
		expect(container.querySelector('.rk-chat__settings')).not.toBeNull()
		expect(container.querySelector('.rk-chat__env')).toBeNull()
	})

	it('打开环境不丢草稿与编辑态', async () => {
		const { container } = await setup({ initialMessages: history })

		await click(button(container, '编辑'))
		await click(button(container, '环境'))
		await click(button(container, '返回'))

		expect(container.textContent).toContain('编辑后重发')
		expect(textarea(container).value).toBe('旧问题')
	})
})

describe('ChatPanel 设置', () => {
	it('目录为空时设置面板与模型菜单保持空白', async () => {
		const { container } = await setup()

		await click(button(container, '设置'))
		expect(container.textContent).toContain('还没有供应商，先新增一个')
		expect(container.querySelector('.rk-chat__provider-list')).toBeNull()

		await click(button(container, '关闭'))
		await click(container.querySelector<HTMLButtonElement>('.rk-chat__model-button')!)
		expect(container.textContent).toContain('还没有模型')
	})

	it('编辑供应商里的模型并写入目录', async () => {
		const { container, modelCatalog } = await setup({}, testCatalog())

		await click(button(container, '设置'))
		expect(container.textContent).toContain('填入各供应商的 API 密钥即可使用其模型')
		await click(button(container, '编辑'))
		expect(container.textContent).toContain('编辑供应商')

		await click(container.querySelector<HTMLButtonElement>('.rk-chat__model-item-toggle')!)
		typeText(container.querySelector<HTMLInputElement>('input[name="model"]')!, 'next-model')
		await flush(1)
		await click(button(container, '保存'))
		await flush(1)

		const saved = modelCatalog.get()
		expect(saved?.providers).toHaveLength(1)
		expect(saved?.providers[0].models[0]?.model).toBe('next-model')
		expect(container.querySelector('.rk-chat__provider-list')).not.toBeNull()
	})

	it('供应商地址非法时给出字段错误且不写目录', async () => {
		const { container, modelCatalog } = await setup({}, testCatalog())

		await click(button(container, '设置'))
		await click(button(container, '编辑'))
		typeText(container.querySelector<HTMLInputElement>('input[name="baseURL"]')!, 'not-a-url')
		await flush(1)
		await click(button(container, '保存'))
		await flush(1)

		expect(container.textContent).toContain('需要 http 或 https 地址')
		expect(container.textContent).toContain('编辑供应商')
		expect(modelCatalog.get()?.providers[0].baseURL).toBe('https://api.test/v1')
	})

	it('温度越界时展开对应模型并阻止保存', async () => {
		const { container, modelCatalog } = await setup({}, testCatalog())

		await click(button(container, '设置'))
		await click(button(container, '编辑'))
		const toggle = container.querySelector<HTMLButtonElement>('.rk-chat__model-item-toggle')!
		await click(toggle)
		typeText(container.querySelector<HTMLInputElement>('input[name="temperature"]')!, '3')
		await flush(1)
		await click(toggle)
		await click(button(container, '保存'))
		await flush(1)

		expect(container.textContent).toContain('温度需在 0 到 2 之间')
		expect(container.querySelector('.rk-chat__model-item[data-open="true"]')).not.toBeNull()
		expect(modelCatalog.get()?.providers[0].models[0].temperature).toBeUndefined()
	})

	it('温度支持逐字输入小数', async () => {
		const { container, modelCatalog } = await setup({}, testCatalog())

		await click(button(container, '设置'))
		await click(button(container, '编辑'))
		await click(container.querySelector<HTMLButtonElement>('.rk-chat__model-item-toggle')!)
		const input = container.querySelector<HTMLInputElement>('input[name="temperature"]')!
		typeText(input, '0')
		await flush(1)
		typeText(input, '0.')
		await flush(1)
		expect(input.value).toBe('0.')
		typeText(input, '0.7')
		await flush(1)
		await click(button(container, '保存'))
		await flush(1)

		expect(modelCatalog.get()?.providers[0].models[0].temperature).toBe(0.7)
	})

	it('返回列表时放弃供应商修改', async () => {
		const { container, modelCatalog } = await setup({}, testCatalog())

		await click(button(container, '设置'))
		await click(button(container, '编辑'))
		typeText(container.querySelector<HTMLInputElement>('input[name="providerName"]')!, '改过的名字')
		await flush(1)
		await click(button(container, '取消'))
		await flush(1)

		expect(container.querySelector('.rk-chat__provider-list')).not.toBeNull()
		expect(container.textContent).not.toContain('改过的名字')
		expect(modelCatalog.get()?.providers[0].name).toBe('api.test')
	})

	it('输入区模型切换应用设置并写入目录', async () => {
		const provider = createCatalogProvider('Next')
		provider.baseURL = 'https://next.test/v1'
		provider.apiKey = 'sk-next'
		const model = createCatalogModel('next-model')
		model.contextWindow = 16_384
		model.reasoningLevels = ['low', 'high']
		provider.models.push(model)
		const catalog: ModelCatalog = {
			providers: [provider],
			activeProviderId: null,
			activeModelId: null,
		}

		const { container, agent, modelCatalog } = await setup({}, catalog)
		await click(container.querySelector<HTMLButtonElement>('.rk-chat__model-button')!)
		const row = Array.from(
			container.querySelectorAll<HTMLButtonElement>('.rk-chat__model-row')
		).find((node) => node.textContent?.includes('next-model'))
		expect(row).toBeTruthy()
		await click(row!)
		await flush(2)

		expect(agent.snapshot.model?.model).toBe('next-model')
		expect(agent.snapshot.model?.baseURL).toBe('https://next.test/v1')
		expect(modelCatalog.get()?.activeModelId).toBe(model.id)
		expect(container.querySelector('.rk-chat__model-name')?.textContent).toBe('next-model')
	})

	it('目录编辑不影响当前会话，选用后才生效', async () => {
		const { container, agent } = await setup({}, testCatalog())

		await click(button(container, '设置'))
		await click(button(container, '编辑'))
		await click(container.querySelector<HTMLButtonElement>('.rk-chat__model-item-toggle')!)
		typeText(container.querySelector<HTMLInputElement>('input[name="model"]')!, 'next-model')
		await flush(1)
		await click(button(container, '保存'))
		await flush(1)
		await click(button(container, '关闭'))
		await flush(1)

		expect(agent.snapshot.model?.model).toBe('test-model')

		await click(container.querySelector<HTMLButtonElement>('.rk-chat__model-button')!)
		const row = Array.from(
			container.querySelectorAll<HTMLButtonElement>('.rk-chat__model-row')
		).find((node) => node.textContent?.includes('next-model'))
		expect(row).toBeTruthy()
		await click(row!)
		await flush(2)

		expect(agent.snapshot.model?.model).toBe('next-model')
	})

	it('模型能力开关写入目录并在选用时生效', async () => {
		const { container, agent, modelCatalog } = await setup({}, testCatalog())

		await click(button(container, '设置'))
		await click(button(container, '编辑'))
		await click(container.querySelector<HTMLButtonElement>('.rk-chat__model-item-toggle')!)
		const replay = container.querySelector<HTMLInputElement>('input[name="replayReasoning"]')!
		expect(replay.checked).toBe(true)
		await click(replay)
		await click(replay)
		await click(container.querySelector<HTMLInputElement>('input[name="tools"]')!)
		typeText(container.querySelector<HTMLInputElement>('input[name="temperature"]')!, '0.7')
		await flush(1)
		await click(button(container, '保存'))
		await flush(1)

		const saved = modelCatalog.get()?.providers[0].models[0]
		expect(saved?.replayReasoning).toBe(true)
		expect(saved?.tools).toBe(false)
		expect(saved?.temperature).toBe(0.7)

		await click(button(container, '关闭'))
		await flush(1)
		await click(container.querySelector<HTMLButtonElement>('.rk-chat__model-button')!)
		const row = Array.from(
			container.querySelectorAll<HTMLButtonElement>('.rk-chat__model-row')
		).find((node) => node.textContent?.includes('test-model'))
		await click(row!)
		await flush(2)

		expect(agent.snapshot.model?.capabilities.replayReasoning).toBe(true)
		expect(agent.snapshot.model?.capabilities.tools).toBe(false)
		expect(agent.snapshot.model?.generation?.temperature).toBe(0.7)
	})

	it('新增供应商与模型后写入目录并可选用', async () => {
		const { container, agent, modelCatalog } = await setup()

		await click(button(container, '设置'))
		expect(container.textContent).toContain('还没有供应商，先新增一个')
		await click(button(container, '新增供应商'))
		await flush(1)
		typeText(container.querySelector<HTMLInputElement>('input[name="providerName"]')!, '第二供应商')
		typeText(
			container.querySelector<HTMLInputElement>('input[name="baseURL"]')!,
			'https://second.test/v1'
		)
		typeText(container.querySelector<HTMLInputElement>('input[name="apiKey"]')!, 'sk-second')
		await click(button(container, '新增模型'))
		await flush(1)
		typeText(container.querySelector<HTMLInputElement>('input[name="model"]')!, 'second-model')
		typeText(container.querySelector<HTMLInputElement>('input[name="contextWindow"]')!, '16000')
		typeText(container.querySelector<HTMLInputElement>('input[name="maxTokens"]')!, '2048')
		await flush(1)
		await click(button(container, '保存'))
		await flush(1)

		const saved = modelCatalog.get()
		expect(saved?.providers).toHaveLength(1)
		const provider = saved!.providers[0]
		expect(provider.name).toBe('第二供应商')
		expect(provider.baseURL).toBe('https://second.test/v1')
		expect(provider.apiKey).toBe('sk-second')
		expect(provider.models[0]).toMatchObject({
			model: 'second-model',
			contextWindow: 16_000,
			maxOutputTokens: 2048,
		})

		await click(button(container, '关闭'))
		await flush(1)
		await click(container.querySelector<HTMLButtonElement>('.rk-chat__model-button')!)
		const row = Array.from(
			container.querySelectorAll<HTMLButtonElement>('.rk-chat__model-row')
		).find((node) => node.textContent?.includes('second-model'))
		await click(row!)
		await flush(2)

		expect(agent.snapshot.model?.baseURL).toBe('https://second.test/v1')
		expect(agent.snapshot.model?.capabilities.contextWindow).toBe(16_000)
		expect(agent.snapshot.model?.generation?.maxTokens).toBe(2048)
		expect(agent.snapshot.model?.hasApiKey).toBe(true)
	})

	it('从 /models 拉取模型后写入目录并选用', async () => {
		const { container, agent, modelCatalog } = await setup({}, testCatalog())
		const original = globalThis.fetch
		globalThis.fetch = (async () =>
			new Response(
				JSON.stringify({
					data: [
						{
							id: 'pulled-a',
							context_length: 262144,
							input_modalities: [{ type: 'text' }, { type: 'image' }],
						},
						{ id: 'pulled-b', context_length: 131072, input_modalities: [{ type: 'text' }] },
					],
				})
			)) as typeof fetch

		try {
			await click(button(container, '设置'))
			await click(button(container, '编辑'))
			await click(button(container, '拉取模型'))
			await flush(4)

			const names = Array.from(container.querySelectorAll('.rk-chat__model-item-name')).map(
				(node) => node.textContent?.trim()
			)
			expect(names).toContain('pulled-a')
			expect(names).toContain('pulled-b')

			await click(button(container, '保存'))
			await flush(1)
			const saved = modelCatalog.get()?.providers[0].models ?? []
			expect(saved.find((model) => model.model === 'pulled-a')).toMatchObject({
				contextWindow: 262144,
				image: true,
			})
			expect(saved.find((model) => model.model === 'pulled-b')).toMatchObject({
				contextWindow: 131072,
				image: false,
			})

			await click(button(container, '关闭'))
			await flush(1)
			await click(container.querySelector<HTMLButtonElement>('.rk-chat__model-button')!)
			const row = Array.from(
				container.querySelectorAll<HTMLButtonElement>('.rk-chat__model-row')
			).find((node) => node.textContent?.includes('pulled-b'))
			await click(row!)
			await flush(2)

			expect(agent.snapshot.model?.model).toBe('pulled-b')
		} finally {
			globalThis.fetch = original
		}
	})

	it('传入 fetchImpl 时拉取模型走注入的 transport', async () => {
		const calls: string[] = []
		const injected = (async (input: RequestInfo | URL) => {
			calls.push(String(input))
			return new Response(JSON.stringify({ data: [{ id: 'injected-model' }] }))
		}) as typeof fetch
		const original = globalThis.fetch
		globalThis.fetch = (async () => {
			throw new Error('不应退到全局 fetch')
		}) as typeof fetch

		try {
			const { container } = await setup({}, testCatalog(), injected)
			await click(button(container, '设置'))
			await click(button(container, '编辑'))
			await click(button(container, '拉取模型'))
			await flush(4)

			expect(calls).toEqual(['https://api.test/v1/models'])
			expect(container.textContent).toContain('injected-model')
		} finally {
			globalThis.fetch = original
		}
	})

	it('新增推理等级写入目录并可在输入区选用', async () => {
		const { container, agent, modelCatalog } = await setup({}, testCatalog())

		await click(button(container, '设置'))
		await click(button(container, '编辑'))
		await click(container.querySelector<HTMLButtonElement>('.rk-chat__model-item-toggle')!)
		typeText(container.querySelector<HTMLInputElement>('input[name="reasoningLevels"]')!, 'xhigh')
		await click(button(container, '添加'))
		await flush(1)

		expect(container.textContent).toContain('xhigh')
		await click(button(container, '保存'))
		await flush(1)
		expect(modelCatalog.get()?.providers[0].models[0].reasoningLevels).toContain('xhigh')

		await click(button(container, '关闭'))
		await flush(1)
		await click(container.querySelector<HTMLButtonElement>('.rk-chat__model-button')!)
		await click(container.querySelector<HTMLButtonElement>('.rk-chat__pop-link')!)
		await click(button(container, 'xhigh'))
		await flush(2)

		expect(agent.snapshot.model?.reasoning).toBe('xhigh')
	})

	it('删除供应商后清理目录选中项', async () => {
		const first = createCatalogProvider('第一个')
		first.baseURL = 'https://api.test/v1'
		const firstModel = createCatalogModel('test-model')
		first.models.push(firstModel)
		const second = createCatalogProvider('第二个')
		second.baseURL = 'https://second.test/v1'
		const secondModel = createCatalogModel('second-model')
		second.models.push(secondModel)
		const catalog: ModelCatalog = {
			providers: [first, second],
			activeProviderId: second.id,
			activeModelId: secondModel.id,
		}

		const { container, modelCatalog } = await setup({}, catalog)
		await click(button(container, '设置'))

		const rows = container.querySelectorAll<HTMLElement>('.rk-chat__provider')
		expect(rows).toHaveLength(2)
		const remove = Array.from(rows[1].querySelectorAll<HTMLButtonElement>('button')).find(
			(node) => node.textContent?.trim() === '删除'
		)!
		await click(remove)
		await flush(1)

		const saved = modelCatalog.get()
		expect(saved?.providers).toHaveLength(1)
		expect(saved?.providers[0].id).toBe(first.id)
		expect(saved?.activeProviderId).toBeNull()
		expect(saved?.activeModelId).toBeNull()
	})

	it('选用无密钥的供应商时不沿用旧密钥', async () => {
		const provider = createCatalogProvider('第三方')
		provider.baseURL = 'https://third.test/v1'
		const model = createCatalogModel('third-model')
		model.contextWindow = 8192
		provider.models.push(model)
		const catalog: ModelCatalog = {
			providers: [provider],
			activeProviderId: null,
			activeModelId: null,
		}

		const { container, agent } = await setup(
			{ apiKey: 'sk-old', getApiKey: () => 'sk-old' },
			catalog
		)

		await click(container.querySelector<HTMLButtonElement>('.rk-chat__model-button')!)
		const row = Array.from(
			container.querySelectorAll<HTMLButtonElement>('.rk-chat__model-row')
		).find((node) => node.textContent?.includes('third-model'))
		await click(row!)
		await flush(2)

		expect(agent.snapshot.model?.baseURL).toBe('https://third.test/v1')
		expect(agent.snapshot.model?.hasApiKey).toBe(false)
	})

	it('宿主自定义推理档位进入目录并在输入区保留展示名', async () => {
		const { container } = await setup(
			{
				reasoningOptions: [
					{ value: '' },
					{ value: 'minimal', label: '极简' },
					{ value: 'xhigh', label: '超高' },
				],
			},
			testCatalog(['minimal', 'xhigh'])
		)

		await click(button(container, '设置'))
		await click(button(container, '编辑'))
		await click(container.querySelector<HTMLButtonElement>('.rk-chat__model-item-toggle')!)
		expect(container.textContent).toContain('minimal')
		expect(container.textContent).toContain('xhigh')

		await click(button(container, '保存'))
		await flush(1)
		await click(button(container, '关闭'))
		await flush(1)

		await click(container.querySelector<HTMLButtonElement>('.rk-chat__model-button')!)
		await click(container.querySelector<HTMLButtonElement>('.rk-chat__pop-link')!)
		const levelLabels = Array.from(
			container.querySelectorAll<HTMLButtonElement>('.rk-chat__model-row')
		).map((level) => level.textContent?.trim())
		expect(levelLabels).toContain('极简')
		expect(levelLabels).toContain('超高')
		expect(
			container.querySelector('.rk-chat__model-row[aria-selected="true"]')?.textContent?.trim()
		).toContain('默认')
	})
})

describe('ChatPanel 错误与编辑', () => {
	it('可重试错误给出重试入口', async () => {
		const { container, respondWith } = await setup()

		respondWith(500)
		typeText(textarea(container), 'hi')
		await flush(1)
		await pressEnter(textarea(container))
		await flush(4)

		expect(container.querySelector('.rk-chat__error')?.textContent).toContain('HTTP 500')
		expect(button(container, '重试')).toBeTruthy()
	})

	it('编辑用户消息后重发', async () => {
		const { container, agent } = await setup({ initialMessages: history })

		await click(button(container, '编辑'))
		await flush(1)

		expect(container.textContent).toContain('编辑后重发')
		expect(textarea(container).value).toBe('旧问题')

		typeText(textarea(container), '新问题')
		await flush(1)
		await click(button(container, '发送'))
		await flush(3)

		expect(agent.snapshot.messages).toHaveLength(2)
		expect(agent.snapshot.messages[0]).toMatchObject({ role: 'user', content: '新问题' })
	})

	it('没有可压缩轮次时压缩按钮禁用', async () => {
		const { container } = await setup({ initialMessages: history })

		expect(button(container, '压缩').disabled).toBe(true)
	})
})

describe('ChatPanel 多会话', () => {
	it('挂载空会话组时自动创建首个会话', async () => {
		const { container, workspace } = await setupWorkspace()
		await flush(1)

		expect(workspace.snapshot.entries).toHaveLength(1)
		expect(container.querySelectorAll('.rk-chat__rail-list [data-session-id]')).toHaveLength(1)
	})

	it('新建会话追加在列表末尾', async () => {
		const { container, workspace } = await setupWorkspace({ initial: 1, seedFirst: history })

		const plus = container.querySelector<HTMLButtonElement>('button[aria-label="新建会话"]')!
		await click(plus)
		await flush(1)

		const ids = [
			...container.querySelectorAll<HTMLButtonElement>('.rk-chat__rail-list [data-session-id]'),
		].map((node) => node.dataset.sessionId)

		expect(ids).toHaveLength(2)
		expect(ids.at(-1)).toBe(workspace.activeId)
	})

	it('切换会话保留各自的草稿', async () => {
		const { container, workspace } = await setupWorkspace({ initial: 2 })
		const [first, second] = workspace.snapshot.entries

		typeText(textarea(container), '第一份草稿')
		await flush(1)
		await click(sessionButton(container, second.id))
		await flush(1)

		expect(workspace.activeId).toBe(second.id)
		expect(textarea(container).value).toBe('')

		typeText(textarea(container), '第二份草稿')
		await flush(1)
		await click(sessionButton(container, first.id))
		await flush(1)

		expect(workspace.activeId).toBe(first.id)
		expect(textarea(container).value).toBe('第一份草稿')
		expect(workspace.snapshot.entries).toHaveLength(2)
	})

	it('切走空会话后自动关闭它', async () => {
		const { container, workspace } = await setupWorkspace({ initial: 2 })
		const [first, second] = workspace.snapshot.entries

		await click(sessionButton(container, second.id))
		await flush(1)

		expect(workspace.activeId).toBe(second.id)
		expect(workspace.session(first.id)).toBeNull()
		expect(workspace.snapshot.entries).toHaveLength(1)
	})

	it('新建会话时关闭被离开的空会话', async () => {
		const { container, workspace } = await setupWorkspace({ initial: 1 })
		const firstId = workspace.activeId!

		const plus = container.querySelector<HTMLButtonElement>('button[aria-label="新建会话"]')!
		await click(plus)
		await flush(1)

		expect(workspace.snapshot.entries).toHaveLength(1)
		expect(workspace.activeId).not.toBe(firstId)
		expect(workspace.session(firstId)).toBeNull()
	})

	it('最后一个会话不能右键删除', async () => {
		const { container, workspace } = await setupWorkspace({ initial: 1 })
		const [only] = workspace.snapshot.entries

		await rightClick(sessionButton(container, only.id))
		const item = button(container, '最后一个会话不能删除')

		expect(item.disabled).toBe(true)
		expect(item.closest('.rk-chat__session-menu')).toBeTruthy()
	})

	it('空会话不能手动删除', async () => {
		const { container, workspace } = await setupWorkspace({ initial: 2 })
		const [first] = workspace.snapshot.entries

		await rightClick(sessionButton(container, first.id))
		const item = button(container, '空会话不能删除')

		expect(item.disabled).toBe(true)
	})

	it('右键删除非空会话', async () => {
		const { container, workspace } = await setupWorkspace({ initial: 2, seedFirst: history })
		const seeded = workspace.snapshot.entries.find(
			(entry) => (workspace.session(entry.id)?.snapshot.items.length ?? 0) > 0
		)!
		const other = workspace.snapshot.entries.find((entry) => entry.id !== seeded.id)!

		await rightClick(sessionButton(container, seeded.id))
		const item = button(container, '删除会话')
		expect(item.disabled).toBe(false)
		await click(item)
		await flush(1)

		expect(workspace.snapshot.entries).toHaveLength(1)
		expect(workspace.activeId).toBe(other.id)
		expect(workspace.session(seeded.id)).toBeNull()
	})

	it('打开设置前清理空会话', async () => {
		const { container, workspace } = await setupWorkspace({ initial: 2 })

		await click(button(container, '设置'))
		await flush(1)

		expect(workspace.snapshot.entries).toHaveLength(1)
		expect(container.querySelector('.rk-chat__settings-title')?.textContent).toBe('模型设置')
		expect(container.querySelector('.rk-chat__thread')).toBeNull()
	})

	it('环境页取会话组环境，不随选中会话切换', async () => {
		const alpha = tool({
			description: 'Alpha tool',
			inputSchema: z.object({}),
			execute: async () => ({ content: 'alpha' }),
		})
		const beta = tool({
			description: 'Beta tool',
			inputSchema: z.object({}),
			execute: async () => ({ content: 'beta' }),
		})
		const harnesses = [
			createSession({ initialMessages: history, tools: { alpha } }),
			createSession({ initialMessages: history, tools: { beta } }),
		]
		let index = 0
		const workspace = new ChatWorkspaceStore({
			createSession: () => harnesses[index++].session,
		})
		workspace.create()
		const second = workspace.create()
		const modelCatalog = new ModelCatalogStore(memoryStorage())
		const view = await mount(createElement(ChatPanel, { workspace, modelCatalog }))
		cleanups.push(async () => {
			await view.unmount()
			workspace.dispose()
		})

		expect(workspace.activeId).toBe(second.id)
		await click(button(view.container, '环境'))
		const text = view.container.textContent ?? ''

		expect(text).toContain('alpha')
		expect(text).not.toContain('beta')
	})

	it('后台会话收尾显示未读圆点，选中后清除', async () => {
		const { container, sessions, workspace } = await setupWorkspace({
			initial: 2,
			hold: true,
		})
		const [newer, older] = workspace.snapshot.entries

		workspace.select(older.id)
		await flush(1)
		typeText(textarea(container), 'hi')
		await flush(1)
		await pressEnter(textarea(container))
		await flush(1)

		workspace.select(newer.id)
		await flush(1)
		sessions[0].release()
		await flush(4)

		const unreadButton = sessionButton(container, older.id)
		expect(unreadButton.dataset.unread).toBe('true')
		expect(unreadButton.querySelector('.rk-chat__rail-unread')).toBeTruthy()

		await click(unreadButton)
		await flush(1)
		expect(sessionButton(container, older.id).dataset.unread).toBeUndefined()
	})

	it('任一会话忙时设置入口禁用', async () => {
		const { container, sessions, workspace } = await setupWorkspace({
			initial: 2,
			hold: true,
		})

		typeText(textarea(container), 'hi')
		await flush(1)
		await pressEnter(textarea(container))
		await flush(1)

		expect(workspace.snapshot.entries.some((entry) => entry.busy)).toBe(true)
		expect(button(container, '设置').disabled).toBe(true)

		for (const harness of sessions) harness.release()
		await flush(4)
	})
})
