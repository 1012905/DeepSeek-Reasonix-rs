import type { Agent, AgentPlugin, AgentSnapshot } from '@rikka-agentjs/agent'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import maskStyles from './controller/mask/SimulatorMask.module.css'
import { createBrowserPlugin } from './plugin'
import { installLayout, setBox } from './testing/layout'

const MASK_ID = 'rikka-agentjs-runtime_simulator-mask'

let restoreLayout: () => void = () => {}
let plugins: AgentPlugin[] = []

function fakeAgent() {
	const listeners = new Set<(snapshot: AgentSnapshot) => void>()
	const agent = {
		subscribe(listener: (snapshot: AgentSnapshot) => void) {
			listeners.add(listener)
			return () => listeners.delete(listener)
		},
	} as unknown as Agent

	return {
		agent,
		listeners,
		emit(status: AgentSnapshot['status']) {
			for (const listener of listeners) listener({ status } as AgentSnapshot)
		},
	}
}

function createPlugin(config: Parameters<typeof createBrowserPlugin>[0] = {}) {
	const plugin = createBrowserPlugin(config)
	plugins.push(plugin)
	return plugin
}

function mountFixture() {
	document.body.innerHTML = `
		<div id="root">
			<button id="btn">Click me</button>
		</div>
	`
	const root = document.getElementById('root')!
	const button = document.getElementById('btn')!
	setBox(root, { left: 0, top: 0, width: 320, height: 240 })
	setBox(button, { left: 10, top: 10, width: 100, height: 30 })
}

beforeEach(() => {
	restoreLayout = installLayout()
	mountFixture()
})

afterEach(() => {
	for (const plugin of plugins) plugin.dispose?.()
	plugins = []
	document.body.innerHTML = ''
	restoreLayout()
})

describe('createBrowserPlugin', () => {
	it('exposes the browser prompt, tools and page context', async () => {
		const plugin = createPlugin()

		expect(plugin.name).toBe('browser')
		expect(plugin.systemPrompt).toContain('browser automation agent')
		expect(Object.keys(plugin.tools ?? {})).toEqual(
			expect.arrayContaining([
				'click_element_by_index',
				'input_text',
				'select_dropdown_option',
				'scroll',
				'scroll_horizontally',
				'wait',
			])
		)
		expect(plugin.tools).not.toHaveProperty('execute_javascript')

		const context = await plugin.context!()
		expect(context).toContain('<browser_state>')
		expect(context).toContain('Click me')
		expect(context).toContain('</browser_state>')
	})

	it('can disable tools while keeping the page context', async () => {
		const plugin = createPlugin({ enableTools: false })

		expect(plugin.tools).toEqual({})
		expect(await plugin.context!()).toContain('Click me')
	})

	it('registers execute_javascript when explicitly enabled', () => {
		const plugin = createPlugin({ enableExecuteJavascript: true })

		expect(plugin.tools).toHaveProperty('execute_javascript')
	})

	it('applies transformPageContent before the content enters the context', async () => {
		const plugin = createPlugin({
			transformPageContent: (content) => content.replace('Click me', '[masked]'),
		})

		const context = await plugin.context!()
		expect(context).toContain('[masked]')
		expect(context).not.toContain('Click me')
	})

	it('shows the mask while the agent is running and hides it when idle', async () => {
		const plugin = createPlugin({ enableMask: true })
		const fake = fakeAgent()

		plugin.setup?.(fake.agent)
		const mask = await vi.waitFor(() => {
			const element = document.getElementById(MASK_ID)
			expect(element).toBeTruthy()
			return element!
		})
		expect(mask.classList.contains(maskStyles.visible)).toBe(false)

		fake.emit('running')
		await vi.waitFor(() => {
			expect(mask.classList.contains(maskStyles.visible)).toBe(true)
		})

		fake.emit('idle')
		await vi.waitFor(
			() => {
				expect(mask.classList.contains(maskStyles.visible)).toBe(false)
			},
			{ timeout: 2000 }
		)
	})

	it('does not create a mask by default and cleans up on dispose', async () => {
		const plugin = createPlugin()
		const fake = fakeAgent()

		plugin.setup?.(fake.agent)
		await Promise.resolve()
		expect(document.getElementById(MASK_ID)).toBeNull()

		fake.emit('running')
		expect(fake.listeners.size).toBe(0)

		plugin.dispose?.()
		expect(document.getElementById(MASK_ID)).toBeNull()
	})

	it('removes the mask and unsubscribes on dispose', async () => {
		const plugin = createPlugin({ enableMask: true })
		const fake = fakeAgent()

		plugin.setup?.(fake.agent)
		await vi.waitFor(() => {
			expect(document.getElementById(MASK_ID)).toBeTruthy()
		})
		expect(fake.listeners.size).toBe(1)

		plugin.dispose?.()

		expect(document.getElementById(MASK_ID)).toBeNull()
		expect(fake.listeners.size).toBe(0)
	})
})
