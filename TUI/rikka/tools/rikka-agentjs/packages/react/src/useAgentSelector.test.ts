import type { Agent, AgentMessage, AgentSnapshot } from '@rikka-agentjs/agent'
import { act, createElement } from 'react'
import { renderToString } from 'react-dom/server'
import { describe, expect, it } from 'vitest'

import { FakeAgent, asAgent, mount } from './testUtils'
import { useAgentSelector } from './useAgentSelector'

function message(id: string, content: string): AgentMessage {
	return { id, role: 'user', content, createdAt: 1 }
}

const userMessage: AgentMessage = message('m1', 'hi')

function createHarness<T>(
	agent: Agent,
	selector: (snapshot: AgentSnapshot) => T,
	isEqual?: (previous: T, next: T) => boolean
) {
	let latest: T | undefined
	let renders = 0

	function App() {
		renders += 1
		latest = useAgentSelector(agent, selector, isEqual)
		return createElement('div', null, String(latest))
	}

	return {
		App,
		get value(): T {
			return latest!
		},
		get renders(): number {
			return renders
		},
	}
}

describe('useAgentSelector', () => {
	it('首次渲染返回选中的值', async () => {
		const harness = createHarness(asAgent(new FakeAgent()), (snapshot) => snapshot.status)
		const { container, root } = await mount(createElement(harness.App))

		expect(container.textContent).toBe('idle')

		await act(async () => {
			root.unmount()
		})
	})

	it('选中值变化时重渲染', async () => {
		const fake = new FakeAgent()
		const harness = createHarness(asAgent(fake), (snapshot) => snapshot.status)
		const { container, root } = await mount(createElement(harness.App))
		const initialRenders = harness.renders

		await act(async () => {
			fake.update({ status: 'running' })
		})

		expect(container.textContent).toBe('running')
		expect(harness.renders).toBeGreaterThan(initialRenders)

		await act(async () => {
			root.unmount()
		})
	})

	it('未选中的字段变化不触发渲染', async () => {
		const fake = new FakeAgent()
		const harness = createHarness(asAgent(fake), (snapshot) => snapshot.status)
		const { root } = await mount(createElement(harness.App))
		const initialRenders = harness.renders

		await act(async () => {
			fake.update({
				messages: [userMessage],
				usage: { promptTokens: 1, completionTokens: 1, totalTokens: 2 },
			})
		})

		expect(harness.renders).toBe(initialRenders)
		expect(harness.value).toBe('idle')

		await act(async () => {
			root.unmount()
		})
	})

	it('按选中字段更新消息数量', async () => {
		const fake = new FakeAgent()
		const harness = createHarness(asAgent(fake), (snapshot) => snapshot.messages.length)
		const { container, root } = await mount(createElement(harness.App))

		await act(async () => {
			fake.update({ messages: [userMessage] })
		})

		expect(container.textContent).toBe('1')
		expect(harness.value).toBe(1)

		await act(async () => {
			root.unmount()
		})
	})

	it('自定义比较函数让对象选择保持稳定', async () => {
		const fake = new FakeAgent()
		const harness = createHarness(
			asAgent(fake),
			(snapshot) => ({ count: snapshot.messages.length }),
			(previous, next) => previous.count === next.count
		)
		const { root } = await mount(createElement(harness.App))
		const initialRenders = harness.renders
		const initialValue = harness.value

		await act(async () => {
			fake.update({ status: 'running' })
		})

		expect(harness.renders).toBe(initialRenders)
		expect(harness.value).toBe(initialValue)

		await act(async () => {
			fake.update({ messages: [userMessage] })
		})

		expect(harness.value.count).toBe(1)
		expect(harness.renders).toBeGreaterThan(initialRenders)

		await act(async () => {
			root.unmount()
		})
	})

	it('切换 agent 时按新的快照重新选择', async () => {
		const first = new FakeAgent()
		first.update({ messages: [message('a1', 'A1'), message('a2', 'A2')] })
		const second = new FakeAgent()
		second.update({ messages: [message('b1', 'B1'), message('b2', 'B2')] })

		function App({ agent }: { agent: Agent }) {
			const messages = useAgentSelector(
				agent,
				(snapshot) => snapshot.messages,
				(previous, next) => previous.length === next.length
			)
			return createElement(
				'div',
				null,
				messages
					.map((entry) => (typeof entry.content === 'string' ? entry.content : ''))
					.join(',')
			)
		}

		const { container, root } = await mount(createElement(App, { agent: asAgent(first) }))
		expect(container.textContent).toBe('A1,A2')

		await act(async () => {
			root.render(createElement(App, { agent: asAgent(second) }))
		})

		expect(container.textContent).toBe('B1,B2')

		await act(async () => {
			root.unmount()
		})
	})

	it('卸载时取消订阅', async () => {
		const fake = new FakeAgent()
		const harness = createHarness(asAgent(fake), (snapshot) => snapshot.status)
		const { root } = await mount(createElement(harness.App))

		expect(fake.listeners.size).toBe(1)

		await act(async () => {
			root.unmount()
		})

		expect(fake.listeners.size).toBe(0)
	})

	it('SSR 渲染使用服务端快照', () => {
		const harness = createHarness(asAgent(new FakeAgent()), (snapshot) => snapshot.status)

		const html = renderToString(createElement(harness.App))

		expect(html).toContain('idle')
	})
})
