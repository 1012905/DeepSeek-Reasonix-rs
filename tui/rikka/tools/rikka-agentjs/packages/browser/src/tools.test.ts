import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

import { PageController } from './controller/PageController'
import { indexOfElement, installLayout, setBox } from './testing/layout'
import { createBrowserTools } from './tools'

interface Fixture {
	button: HTMLButtonElement
	input: HTMLInputElement
	select: HTMLSelectElement
}

let restoreLayout: () => void = () => {}
let controller: PageController
let fixture: Fixture

const context = () => ({ signal: new AbortController().signal, callId: 'call-1' })

function mountFixture(): Fixture {
	document.body.innerHTML = `
		<div id="root">
			<button id="btn">Click me</button>
			<input id="name" placeholder="Name" />
			<select id="sel"><option>One</option><option>Two</option></select>
		</div>
	`

	const button = document.getElementById('btn') as HTMLButtonElement
	const input = document.getElementById('name') as HTMLInputElement
	const select = document.getElementById('sel') as HTMLSelectElement

	setBox(document.getElementById('root')!, { left: 0, top: 0, width: 320, height: 240 })
	setBox(button, { left: 10, top: 10, width: 100, height: 30 })
	setBox(input, { left: 10, top: 50, width: 180, height: 30 })
	setBox(select, { left: 10, top: 90, width: 180, height: 30 })

	return { button, input, select }
}

function indexOfTag(content: string, tag: string): number {
	const line = content.split('\n').find((item) => item.includes(`<${tag}`))
	if (!line) throw new Error(`Tag "${tag}" not found in browser state`)
	return Number(/\[(\d+)\]/.exec(line)![1])
}

beforeEach(() => {
	restoreLayout = installLayout()
	fixture = mountFixture()
	controller = new PageController()
})

afterEach(() => {
	controller.dispose()
	document.body.innerHTML = ''
	restoreLayout()
	vi.restoreAllMocks()
})

describe('createBrowserTools', () => {
	it('clicks an indexed element', async () => {
		const state = await controller.getBrowserState()
		const tools = createBrowserTools(controller)
		let clicks = 0
		fixture.button.addEventListener('click', () => clicks++)

		const result = await tools.click_element_by_index.execute(
			{ index: indexOfElement(state.content, 'Click me') },
			context()
		)

		expect(clicks).toBe(1)
		expect(result.content).toContain('✅ Clicked element')
	})

	it('types text into an indexed input', async () => {
		const state = await controller.getBrowserState()
		const tools = createBrowserTools(controller)

		const result = await tools.input_text.execute(
			{ index: indexOfTag(state.content, 'input'), text: 'Rikka' },
			context()
		)

		expect(fixture.input.value).toBe('Rikka')
		expect(result.content).toContain('✅ Input text (Rikka)')
	})

	it('selects a dropdown option', async () => {
		const state = await controller.getBrowserState()
		const tools = createBrowserTools(controller)

		const result = await tools.select_dropdown_option.execute(
			{ index: indexOfTag(state.content, 'select'), text: 'Two' },
			context()
		)

		expect(fixture.select.value).toBe('Two')
		expect(result.content).toContain('✅ Selected option (Two)')
	})

	it('reports an unknown element index as a failed result', async () => {
		await controller.getBrowserState()
		const tools = createBrowserTools(controller)

		const result = await tools.click_element_by_index.execute({ index: 999 }, context())

		expect(result.content).toContain('❌ Failed to click element')
		expect(result.content).toContain('No interactive element found at index 999')
	})

	it('deducts time spent since the last page update when waiting', async () => {
		await controller.getBrowserState()
		const tools = createBrowserTools(controller)
		const lastUpdate = await controller.getLastUpdateTime()
		vi.spyOn(Date, 'now').mockReturnValue(lastUpdate + 5000)

		const result = await tools.wait.execute({ seconds: 1 }, context())

		expect(result.content).toBe('✅ Waited for 5.00 seconds.')
	})

	it('aborts a wait through the tool signal', async () => {
		const tools = createBrowserTools(controller)
		const abort = new AbortController()
		abort.abort()

		await expect(
			tools.wait.execute({ seconds: 1 }, { signal: abort.signal, callId: 'call-1' })
		).rejects.toThrow()
	})

	it('registers execute_javascript only when enabled', async () => {
		const withoutScript = createBrowserTools(controller)
		expect(withoutScript).not.toHaveProperty('execute_javascript')

		const tools = createBrowserTools(controller, { enableExecuteJavascript: true })
		expect(tools).toHaveProperty('execute_javascript')

		const result = await tools.execute_javascript.execute({ script: 'return 1 + 2' }, context())
		expect(result.content).toContain('3')
	})
})
