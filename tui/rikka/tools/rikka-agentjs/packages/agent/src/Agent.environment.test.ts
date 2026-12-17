import type { CodeRuntime, CodeRunResult } from '@rikka-agentjs/code-runtime'
import * as z from 'zod/v4'
import { afterEach, describe, expect, it } from 'vitest'

import { Agent } from './Agent'
import { createTestLLM } from './testing/mock'
import { tool } from './tools/registry'
import type { AgentConfig } from './types'

const agents: Agent[] = []

function makeAgent(config: Partial<AgentConfig> = {}) {
	const test = createTestLLM([{ content: 'ok' }])
	const agent = new Agent({
		llm: test.llm,
		stream: false,
		maxStepsPerTurn: 3,
		compression: { threshold: 0.7, keepRecentTurns: 1 },
		...config,
	})
	agents.push(agent)
	return agent
}

function simpleTool(description: string, flags: { readOnly?: boolean; destructive?: boolean } = {}) {
	return tool({
		description,
		...flags,
		inputSchema: z.object({}),
		execute: async () => ({ content: 'ok' }),
	})
}

class FakeRuntime implements CodeRuntime {
	readonly language = 'javascript' as const
	readonly isolation = 'worker' as const
	readonly retainsState = true
	readonly constraints = {
		timeoutMs: 5_000,
		maxProgramBytes: 1_024,
		limits: { maxToolCalls: 3 },
	}

	run(): Promise<CodeRunResult> {
		return Promise.resolve({ output: [] })
	}

	async dispose(): Promise<void> {}
}

afterEach(() => {
	while (agents.length > 0) agents.pop()?.dispose()
})

describe('Agent environment', () => {
	it('summarizes native tools, plugins and runtime settings', () => {
		const agent = makeAgent({
			approve: async () => true,
			tools: {
				gamma: simpleTool('plain'),
				beta: simpleTool('write', { destructive: true }),
				alpha: simpleTool('read', { readOnly: true }),
			},
			plugins: [
				{
					name: 'plug',
					systemPrompt: 'Plugin rules',
					tools: { zeta: simpleTool('plugin tool') },
					context: () => 'plugin context',
				},
			],
			contexts: [{ label: 'workspace', provide: () => 'workspace context' }],
		})
		const environment = agent.environment

		expect(environment.presentation).toBe('native')
		expect(environment.code).toBeNull()
		expect(environment.tools.map((item) => item.name)).toEqual(['alpha', 'beta', 'gamma', 'zeta'])
		expect(environment.tools[0]).toMatchObject({
			name: 'alpha',
			description: 'read',
			readOnly: true,
			destructive: false,
			approval: false,
			modelFacing: true,
			codeCallable: false,
		})
		expect(environment.tools[1]).toMatchObject({
			name: 'beta',
			readOnly: false,
			destructive: true,
			approval: true,
			modelFacing: true,
		})
		expect(environment.tools[2]).toMatchObject({ name: 'gamma', readOnly: false, destructive: false })
		expect(environment.plugins).toEqual([
			{ name: 'plug', systemPrompt: true, tools: ['zeta'], context: true },
		])
		expect(environment.contexts).toEqual(['workspace', 'plug'])
		expect(environment.runtime).toEqual({
			maxStepsPerTurn: 3,
			stream: false,
			compression: { threshold: 0.7, keepRecentTurns: 1 },
		})
		expect(environment.prompt).toBeNull()
		expect(agent.snapshot.environment).toBe(environment)
		expect(Object.isFrozen(environment)).toBe(true)
		expect(Object.isFrozen(environment.tools)).toBe(true)
	})

	it('separates model-facing tools from code bindings in code presentation', () => {
		const agent = makeAgent({
			presentation: 'code',
			codeRuntime: new FakeRuntime(),
			approve: async () => true,
			tools: {
				alpha: simpleTool('read', { readOnly: true }),
				beta: simpleTool('write', { destructive: true }),
			},
		})
		const environment = agent.environment

		expect(environment.presentation).toBe('code')
		expect(environment.code).toEqual({
			language: 'javascript',
			isolation: 'worker',
			retainsState: true,
			constraints: {
				timeoutMs: 5_000,
				maxProgramBytes: 1_024,
				limits: { maxToolCalls: 3 },
			},
			bindings: ['tools.alpha', 'tools.beta'],
			namespaces: ['tools'],
		})
		expect(environment.tools.map((item) => [item.name, item.modelFacing, item.codeCallable])).toEqual([
			['alpha', false, true],
			['beta', false, true],
			['run_code', true, false],
		])
		expect(environment.tools[1].approval).toBe(true)
	})

	it('exposes the last composed prompt after a turn', async () => {
		const agent = makeAgent({
			systemPrompt: 'Base rules',
			plugins: [{ name: 'plug', systemPrompt: 'Plugin rules', context: () => 'plugin context' }],
			contexts: [{ label: 'workspace', provide: () => 'workspace context' }],
		})

		expect(agent.environment.prompt).toBeNull()
		await agent.send('hello')

		const prompt = agent.environment.prompt!
		expect(prompt.segments.map((segment) => [segment.source, segment.label])).toEqual([
			['base', 'base'],
			['plugin', 'plug'],
			['context', 'workspace'],
			['context', 'plug'],
		])
		expect(prompt.text).toContain('Base rules')
		expect(Object.isFrozen(prompt)).toBe(true)
		expect(Object.isFrozen(prompt.segments)).toBe(true)
		expect(prompt.segments.every((segment) => Object.isFrozen(segment))).toBe(true)
		expect(agent.snapshot.environment.prompt).toBe(prompt)
	})

	it('rebuilds the cached environment when compression changes', () => {
		const agent = makeAgent()
		const before = agent.environment

		agent.setCompression({ threshold: 0.5, keepRecentTurns: 2 })

		expect(agent.environment).not.toBe(before)
		expect(agent.environment.runtime.compression).toEqual({
			threshold: 0.5,
			keepRecentTurns: 2,
		})
		expect(agent.snapshot.environment).toBe(agent.environment)
	})
})
