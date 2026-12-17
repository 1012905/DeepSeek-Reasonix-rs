import { act, createElement } from 'react'
import { afterEach, describe, expect, it } from 'vitest'

import { TracePanel } from './TracePanel'
import { createTraceAgent, mount } from './testUtils'

const cleanups: (() => Promise<void> | void)[] = []

async function setup(options: Parameters<typeof createTraceAgent>[0] = {}) {
	const agent = createTraceAgent(options)
	const view = await mount(createElement(TracePanel, { agent }))
	cleanups.push(async () => {
		await view.unmount()
		agent.dispose()
	})
	return { agent, ...view }
}

afterEach(async () => {
	while (cleanups.length > 0) await cleanups.pop()?.()
})

describe('TracePanel', () => {
	it('没有轨迹时显示空态', async () => {
		const { container } = await setup()

		expect(container.textContent).toContain('轨迹')
		expect(container.textContent).toContain('还没有轨迹')
	})

	it('展示轮次、步、提示词来源、工具与用量', async () => {
		const { agent, container } = await setup()

		await agent.send('hi')

		const text = container.textContent ?? ''
		expect(text).toContain('轮次 #1')
		expect(text).toContain('2 步')
		expect(text).toContain('系统提示词')
		expect(text).toContain('基础')
		expect(text).toContain('BASE PROMPT')
		expect(text).toContain('工具调用')
		expect(text).toContain('echo')
		expect(text).toContain('echo:hi')
		expect(text).toContain('用量: 15')
		expect(container.querySelectorAll('.rk-trace__step')).toHaveLength(2)
		expect(container.querySelectorAll('.rk-trace__tool')).toHaveLength(1)
	})

	it('关闭 captureRaw 时不渲染原始数据', async () => {
		const { agent, container } = await setup()

		await agent.send('hi')

		expect(container.textContent).not.toContain('原始请求')
	})

	it('开启 captureRaw 时展示请求与响应原文', async () => {
		const { agent, container } = await setup({ captureRaw: true })

		await agent.send('hi')

		const text = container.textContent ?? ''
		expect(text).toContain('原始请求')
		expect(text).toContain('原始响应')
		expect(text).toContain('"model":"test-model"')
	})

	it('运行中的轮次显示进行中', async () => {
		const { agent, container } = await setup({ hang: true })

		let turn: Promise<unknown> | undefined
		await act(async () => {
			turn = agent.send('hi')
			await Promise.resolve()
		})

		expect(container.querySelector('.rk-trace__chip')?.textContent).toBe('进行中')

		await act(async () => {
			agent.stop()
		})
		await turn
	})

	it('出错的步带错误标记与信息', async () => {
		const { agent, container } = await setup({ fail: true })

		await agent.send('hi')

		const text = container.textContent ?? ''
		expect(text).toContain('出错')
		expect(text).toContain('错误')
		expect(text).toContain('SERVER_ERROR')
	})
})
