import { describe, expect, it, vi } from 'vitest'

import { Agent } from './Agent'
import { DEFAULT_CAPABILITIES, createTestLLM } from './testing/mock'

const visual = (url: string) => ({
	url,
	mimeType: 'image/png',
	width: 120,
	height: 30,
})

const vision = () => ({ ...DEFAULT_CAPABILITIES, vision: true })

describe('visual contexts', () => {
	it('injects visuals into the request but not into history', async () => {
		const { llm, bodies } = createTestLLM([{ content: 'ok' }], {
			capabilities: vision(),
		})
		const agent = new Agent({
			llm,
			stream: false,
			visualContexts: [
				{ label: 'canvas', provide: () => visual('data:image/png;base64,AAA') },
			],
		})

		await agent.send('go')

		expect(JSON.stringify(bodies[0].messages)).toContain('data:image/png;base64,AAA')
		expect(JSON.stringify(agent.snapshot.messages)).not.toContain('base64,AAA')

		const step = agent.trace.turns[0].steps[0]
		expect(step.request.visualContexts).toEqual([
			{ label: 'canvas', width: 120, height: 30, injected: true },
		])
		expect(JSON.stringify(step.request.messages)).not.toContain('base64,AAA')
		expect(step.request.messages.at(-1)?.role).toBe('user')
		expect(agent.environment.visualContexts).toEqual(['canvas'])
	})

	it('skips providers when the model has no vision', async () => {
		const provide = vi.fn(() => visual('data:image/png;base64,BBB'))
		const { llm, bodies } = createTestLLM([{ content: 'ok' }])
		const agent = new Agent({
			llm,
			stream: false,
			visualContexts: [{ label: 'canvas', provide }],
		})

		await agent.send('go')

		expect(provide).not.toHaveBeenCalled()
		expect(JSON.stringify(bodies[0].messages)).not.toContain('base64,BBB')
		expect(agent.trace.turns[0].steps[0].request.visualContexts).toBeUndefined()
	})

	it('merges sources into one message and tolerates failures', async () => {
		const { llm, bodies } = createTestLLM([{ content: 'ok' }], {
			capabilities: vision(),
		})
		const agent = new Agent({
			llm,
			stream: false,
			visualContexts: [
				{ label: 'first', provide: () => visual('data:image/png;base64,ONE') },
				{
					label: 'broken',
					provide: () => {
						throw new Error('no image')
					},
				},
				{ label: 'second', provide: () => visual('data:image/png;base64,TWO') },
			],
		})

		await agent.send('go')

		const wire = JSON.stringify(bodies[0].messages)
		expect(wire).toContain('base64,ONE')
		expect(wire).toContain('base64,TWO')

		const step = agent.trace.turns[0].steps[0]
		const last = step.request.messages.at(-1)
		expect(last?.role).toBe('user')
		if (last?.role === 'user' && typeof last.content !== 'string') {
			expect(last.content.filter((part) => part.type === 'image')).toHaveLength(2)
		}
		expect(step.request.visualContexts).toHaveLength(3)
		expect(step.request.visualContexts?.[1]).toEqual({ label: 'broken', injected: false })
	})

	it('adds no message when providers return nothing', async () => {
		const { llm, bodies } = createTestLLM([{ content: 'ok' }], {
			capabilities: vision(),
		})
		const agent = new Agent({
			llm,
			stream: false,
			visualContexts: [{ label: 'canvas', provide: () => null }],
		})

		await agent.send('go')

		expect(bodies[0].messages).toHaveLength(2)
		expect(agent.trace.turns[0].steps[0].request.visualContexts).toEqual([
			{ label: 'canvas', injected: false },
		])
	})

	it('stops waiting when the turn is aborted', async () => {
		let release: (value: null) => void = () => {}
		const provide = vi.fn(
			() =>
				new Promise<null>((resolve) => {
					release = resolve
				})
		)
		const { llm } = createTestLLM([{ content: 'ok' }], { capabilities: vision() })
		const agent = new Agent({
			llm,
			stream: false,
			visualContexts: [{ label: 'canvas', provide }],
		})

		const turn = agent.send('go')
		await vi.waitFor(() => expect(provide).toHaveBeenCalled())
		agent.stop()

		await expect(turn).resolves.toMatchObject({ stopReason: 'stopped' })
		release(null)
	})

	it('validates source configuration', () => {
		const { llm } = createTestLLM([])
		expect(
			() =>
				new Agent({
					llm,
					visualContexts: [{ label: ' ', provide: () => null }],
				})
		).toThrow()
	})
})
