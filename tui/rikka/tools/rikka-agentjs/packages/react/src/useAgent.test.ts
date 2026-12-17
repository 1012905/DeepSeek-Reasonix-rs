import { Agent, type AgentMessage } from '@rikka-agentjs/agent'
import { act, createElement } from 'react'
import { renderToString } from 'react-dom/server'
import { afterEach, describe, expect, it, vi } from 'vitest'

import { CAPABILITIES, FakeAgent, asAgent, mount } from './testUtils'
import { type UseAgentResult, useAgent } from './useAgent'

function createHarness(agent: Agent) {
	let latest: UseAgentResult | undefined
	let renders = 0

	function App() {
		renders += 1
		latest = useAgent(agent)
		return createElement(
			'div',
			null,
			`${latest.snapshot.status}:${latest.snapshot.messages.length}`
		)
	}

	return {
		App,
		get result(): UseAgentResult {
			return latest!
		},
		get renders(): number {
			return renders
		},
	}
}

const realAgents: Agent[] = []

function createRealAgent(): Agent {
	const fetchMock = vi.fn<typeof fetch>(async () => {
		return new Response(
			JSON.stringify({
				choices: [{ finish_reason: 'stop', message: { content: 'real reply' } }],
				usage: { prompt_tokens: 2, completion_tokens: 3, total_tokens: 5 },
			}),
			{ status: 200, headers: { 'Content-Type': 'application/json' } }
		)
	})
	const agent = new Agent({
		llm: {
			baseURL: 'http://test.local/v1',
			model: 'test-model',
			customFetch: fetchMock,
			capabilities: { ...CAPABILITIES },
			retry: { maxRetries: 0 },
		},
		stream: false,
	})
	realAgents.push(agent)
	return agent
}

afterEach(() => {
	for (const agent of realAgents) agent.dispose()
	realAgents.length = 0
})

describe('useAgent', () => {
	it('首次渲染返回当前 snapshot', async () => {
		const harness = createHarness(asAgent(new FakeAgent()))
		const { container, root } = await mount(createElement(harness.App))

		expect(container.textContent).toBe('idle:0')
		expect(harness.result.snapshot.status).toBe('idle')

		await act(async () => {
			root.unmount()
		})
	})

	it('snapshot 更新触发重渲染', async () => {
		const fake = new FakeAgent()
		const harness = createHarness(asAgent(fake))
		const { container, root } = await mount(createElement(harness.App))
		const initialRenders = harness.renders

		await act(async () => {
			fake.update({ status: 'running' })
		})

		expect(container.textContent).toBe('running:0')
		expect(harness.renders).toBeGreaterThan(initialRenders)

		await act(async () => {
			root.unmount()
		})
	})

	it('动作函数委托给 agent 且引用稳定', async () => {
		const fake = new FakeAgent()
		const harness = createHarness(asAgent(fake))
		const { root } = await mount(createElement(harness.App))
		const {
			send,
			stop,
			setLLM,
			updateLLM,
			setGeneration,
			setReasoning,
			regenerate,
			rewind,
			replaceMessages,
			compress,
			setCompression,
			reset,
		} = harness.result

		await act(async () => {
			await send('hello')
			await send({ text: 'with image', images: [{ url: 'http://img' }] })
			stop()
			setLLM({ baseURL: 'http://test.local/v1', model: 'next-model' })
			updateLLM({ model: 'next-model' })
			setGeneration({ temperature: 0.3 })
			setReasoning('high')
			await regenerate()
			rewind('msg_1')
			replaceMessages([], { usage: { promptTokens: 1, completionTokens: 2, totalTokens: 3 } })
			await compress({ force: true })
			setCompression({ threshold: 0.6 })
			reset()
		})

		expect(fake.send).toHaveBeenNthCalledWith(1, 'hello')
		expect(fake.send).toHaveBeenNthCalledWith(2, {
			text: 'with image',
			images: [{ url: 'http://img' }],
		})
		expect(fake.stop).toHaveBeenCalledTimes(1)
		expect(fake.setLLM).toHaveBeenCalledWith({
			baseURL: 'http://test.local/v1',
			model: 'next-model',
		})
		expect(fake.updateLLM).toHaveBeenCalledWith({ model: 'next-model' })
		expect(fake.setGeneration).toHaveBeenCalledWith({ temperature: 0.3 })
		expect(fake.setReasoning).toHaveBeenCalledWith('high')
		expect(fake.regenerate).toHaveBeenCalledTimes(1)
		expect(fake.rewind).toHaveBeenCalledWith('msg_1')
		expect(fake.replaceMessages).toHaveBeenCalledWith([], {
			usage: { promptTokens: 1, completionTokens: 2, totalTokens: 3 },
		})
		expect(fake.compress).toHaveBeenCalledWith({ force: true })
		expect(fake.setCompression).toHaveBeenCalledWith({ threshold: 0.6 })
		expect(fake.reset).toHaveBeenCalledTimes(1)

		await act(async () => {
			fake.update({ status: 'running' })
		})

		expect(harness.result.send).toBe(send)
		expect(harness.result.stop).toBe(stop)
		expect(harness.result.setLLM).toBe(setLLM)
		expect(harness.result.updateLLM).toBe(updateLLM)
		expect(harness.result.setGeneration).toBe(setGeneration)
		expect(harness.result.setReasoning).toBe(setReasoning)
		expect(harness.result.regenerate).toBe(regenerate)
		expect(harness.result.rewind).toBe(rewind)
		expect(harness.result.replaceMessages).toBe(replaceMessages)
		expect(harness.result.compress).toBe(compress)
		expect(harness.result.setCompression).toBe(setCompression)
		expect(harness.result.reset).toBe(reset)

		await act(async () => {
			root.unmount()
		})
	})

	it('卸载时取消订阅', async () => {
		const fake = new FakeAgent()
		const harness = createHarness(asAgent(fake))
		const { root } = await mount(createElement(harness.App))

		expect(fake.listeners.size).toBe(1)

		await act(async () => {
			root.unmount()
		})

		expect(fake.listeners.size).toBe(0)
	})

	it('切换 agent 时订阅迁移到新实例', async () => {
		const first = new FakeAgent()
		const second = new FakeAgent()

		function App({ agent }: { agent: Agent }) {
			const { snapshot } = useAgent(agent)
			return createElement('div', null, snapshot.status)
		}

		const { container, root } = await mount(createElement(App, { agent: asAgent(first) }))
		expect(first.listeners.size).toBe(1)

		await act(async () => {
			root.render(createElement(App, { agent: asAgent(second) }))
		})

		expect(first.listeners.size).toBe(0)
		expect(second.listeners.size).toBe(1)

		await act(async () => {
			second.update({ status: 'running' })
		})
		expect(container.textContent).toBe('running')

		await act(async () => {
			root.unmount()
		})
		expect(second.listeners.size).toBe(0)
	})

	it('SSR 渲染使用服务端快照', () => {
		const harness = createHarness(asAgent(new FakeAgent()))

		const html = renderToString(createElement(harness.App))

		expect(html).toContain('idle:0')
	})

	it('与真实 Agent 的 send 联动更新消息', async () => {
		const agent = createRealAgent()
		const harness = createHarness(agent)
		const { container, root } = await mount(createElement(harness.App))

		await act(async () => {
			await harness.result.send('hello')
		})

		expect(container.textContent).toBe('idle:2')
		const roles = harness.result.snapshot.messages.map((message: AgentMessage) => message.role)
		expect(roles).toEqual(['user', 'assistant'])

		await act(async () => {
			root.unmount()
		})
	})
})
