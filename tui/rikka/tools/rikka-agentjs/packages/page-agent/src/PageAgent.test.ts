import type { AgentPlugin } from '@rikka-agentjs/agent'
import { afterEach, describe, expect, it, vi } from 'vitest'

import { PageAgent } from './PageAgent'

const CAPABILITIES = {
	tools: true,
	streaming: false,
	reasoning: false,
	namedToolChoice: true,
	contextWindow: 8192,
	vision: false,
}

const agents: PageAgent[] = []

function createAgent(plugins: AgentPlugin[] = []) {
	const bodies: Record<string, any>[] = []
	const fetchMock = vi.fn<typeof fetch>(async (_input, init) => {
		bodies.push(JSON.parse(typeof init?.body === 'string' ? init.body : '{}'))
		return new Response(
			JSON.stringify({
				choices: [{ finish_reason: 'stop', message: { content: '页面已就绪' } }],
				usage: { prompt_tokens: 1, completion_tokens: 1, total_tokens: 2 },
			}),
			{ status: 200, headers: { 'Content-Type': 'application/json' } }
		)
	})

	const agent = new PageAgent({
		llm: {
			baseURL: 'http://test.local/v1',
			model: 'test-model',
			customFetch: fetchMock,
			capabilities: { ...CAPABILITIES },
			retry: { maxRetries: 0 },
		},
		stream: false,
		enableMask: false,
		plugins,
	})
	agents.push(agent)
	return { agent, bodies }
}

afterEach(() => {
	for (const agent of agents) agent.dispose()
	agents.length = 0
	document.body.innerHTML = ''
})

describe('PageAgent', () => {
	it('sends browser tools and page context in one turn', async () => {
		document.body.innerHTML = '<button>Submit</button>'
		const { agent, bodies } = createAgent()

		const result = await agent.send('帮我看看页面')

		expect(result.stopReason).toBe('completed')
		expect(result.message).toBe('页面已就绪')

		const [request] = bodies
		const toolNames = request.tools.map((tool: any) => tool.function.name)
		expect(toolNames).toEqual(
			expect.arrayContaining([
				'click_element_by_index',
				'input_text',
				'select_dropdown_option',
				'scroll',
				'scroll_horizontally',
				'wait',
			])
		)

		const system = request.messages[0]
		expect(system.role).toBe('system')
		expect(system.content).toContain('browser automation agent')
		expect(system.content).toContain('<browser_state>')
	})

	it('keeps host plugins and appends the browser plugin', async () => {
		const order: string[] = []
		const hostPlugin: AgentPlugin = {
			name: 'host',
			systemPrompt: 'HOST_RULES',
			setup: () => order.push('host-setup'),
			dispose: () => order.push('host-dispose'),
		}
		const { agent, bodies } = createAgent([hostPlugin])

		await agent.send('检查页面')

		const system = bodies[0].messages[0]
		expect(system.content).toContain('HOST_RULES')
		expect(system.content).toContain('browser automation agent')
		expect(order).toContain('host-setup')

		agent.dispose()
		expect(order).toContain('host-dispose')
	})
})
