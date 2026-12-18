import { act, createElement } from 'react'
import { afterEach, describe, expect, it } from 'vitest'

import { type ChatPanelPage, ChatSessionRail } from './ChatSessionRail'
import { builtinLabels } from './labels'
import { click, createWorkspace, flush, mount, rightClick, sessionButton } from './testUtils'

const cleanups: (() => Promise<void> | void)[] = []

async function setup(initial = 2) {
	const harness = createWorkspace({ initial })
	const labels = builtinLabels('zh')
	const calls = {
		selected: null as string | null,
		created: 0,
		panel: null as ChatPanelPage,
	}
	const view = await mount(
		createElement(ChatSessionRail, {
			workspace: harness.workspace,
			entries: harness.workspace.snapshot.entries,
			activeId: harness.workspace.activeId,
			panel: null,
			labels,
			showSettings: true,
			showEnvironment: true,
			onSelect: (id: string) => {
				calls.selected = id
				harness.workspace.select(id)
			},
			onCreate: () => {
				calls.created += 1
			},
			onOpenPanel: (panel: Exclude<ChatPanelPage, null>) => {
				calls.panel = panel
			},
		})
	)
	cleanups.push(async () => {
		await view.unmount()
		harness.workspace.dispose()
	})
	return { ...harness, ...view, labels, calls }
}

afterEach(async () => {
	while (cleanups.length > 0) await cleanups.pop()?.()
})

describe('ChatSessionRail', () => {
	it('会话按钮纵排，+ 位于列表末尾，设置与环境固定在底部', async () => {
		const { container, labels } = await setup(3)
		const list = container.querySelector('.rk-chat__rail-list')!
		const buttons = list.querySelectorAll('button')

		expect(buttons).toHaveLength(3)
		expect(Array.from(buttons).every((entry) => entry.dataset.sessionId)).toBe(true)

		const plus = container.querySelector<HTMLButtonElement>(
			`button[aria-label="${labels.newSession}"]`
		)!
		expect(plus.closest('.rk-chat__rail-list')).toBeNull()
		expect(plus.nextElementSibling?.className).toBe('rk-chat__rail-spacer')

		const rail = container.querySelector('.rk-chat__rail')!
		expect(rail.lastElementChild?.getAttribute('aria-label')).toBe(labels.environment)
		expect(rail.querySelector(`button[aria-label="${labels.settings}"]`)).toBeTruthy()
	})

	it('未读会话显示右上角圆点与未读文案', async () => {
		const harness = createWorkspace()
		const first = harness.workspace.create()
		const unread = harness.workspace.create({ activate: false, unread: true })
		const labels = builtinLabels('zh')
		const view = await mount(
			createElement(ChatSessionRail, {
				workspace: harness.workspace,
				entries: harness.workspace.snapshot.entries,
				activeId: harness.workspace.activeId,
				panel: null,
				labels,
				showSettings: true,
				showEnvironment: true,
				onSelect: () => {},
				onCreate: () => {},
				onOpenPanel: () => {},
			})
		)
		cleanups.push(async () => {
			await view.unmount()
			harness.workspace.dispose()
		})

		const unreadButton = sessionButton(view.container, unread.id)
		expect(unreadButton.dataset.unread).toBe('true')
		expect(unreadButton.querySelector('.rk-chat__rail-unread')).toBeTruthy()
		expect(unreadButton.getAttribute('aria-label')).toContain(labels.unread)

		const readButton = sessionButton(view.container, first.id)
		expect(readButton.dataset.unread).toBeUndefined()
		expect(readButton.querySelector('.rk-chat__rail-unread')).toBeNull()
	})

	it('右键菜单只含删除，Esc、外部点击与失焦都会关闭', async () => {
		const { container, workspace } = await setup(2)
		const [first] = workspace.snapshot.entries

		await rightClick(sessionButton(container, first.id))
		const menu = container.querySelector('.rk-chat__session-menu')
		expect(menu?.querySelectorAll('button')).toHaveLength(1)

		await act(async () => {
			document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }))
		})
		expect(container.querySelector('.rk-chat__session-menu')).toBeNull()

		await rightClick(sessionButton(container, first.id))
		await act(async () => {
			document.body.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true }))
		})
		expect(container.querySelector('.rk-chat__session-menu')).toBeNull()

		await rightClick(sessionButton(container, first.id))
		await act(async () => {
			window.dispatchEvent(new Event('blur'))
		})
		expect(container.querySelector('.rk-chat__session-menu')).toBeNull()
	})

	it('菜单贴边时向视口内收', async () => {
		const { container, workspace } = await setup(1)
		const [only] = workspace.snapshot.entries

		await act(async () => {
			sessionButton(container, only.id).dispatchEvent(
				new MouseEvent('contextmenu', {
					bubbles: true,
					cancelable: true,
					clientX: 4000,
					clientY: 4000,
				})
			)
		})

		const menu = container.querySelector<HTMLElement>('.rk-chat__session-menu')!
		const left = parseFloat(menu.style.left)
		const top = parseFloat(menu.style.top)

		expect(left).toBeGreaterThanOrEqual(8)
		expect(left).toBeLessThanOrEqual(Math.max(8, window.innerWidth - 8))
		expect(top).toBeGreaterThanOrEqual(8)
		expect(top).toBeLessThanOrEqual(Math.max(8, window.innerHeight - 8))
	})

	it('+ 触发新建回调', async () => {
		const { container, labels, calls } = await setup(1)

		await click(
			container.querySelector<HTMLButtonElement>(`button[aria-label="${labels.newSession}"]`)!
		)
		await flush(1)

		expect(calls.created).toBe(1)
	})
})
