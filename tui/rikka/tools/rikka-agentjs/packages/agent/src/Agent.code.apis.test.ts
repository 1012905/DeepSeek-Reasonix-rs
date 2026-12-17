import { InlineCodeRuntime } from '@rikka-agentjs/code-runtime'
import * as z from 'zod/v4'
import { describe, expect, it } from 'vitest'

import { Agent } from './Agent'
import { AgentError } from './errors'
import { callTool, createTestLLM } from './testing/mock'
import { tool } from './tools/registry'
import type {
	AgentConfig,
	AgentMessage,
	CodeApiMethod,
	CodeApiNamespace,
} from './types'

const noop: CodeApiMethod = {
	description: 'Noop',
	inputSchema: z.strictObject({}),
	execute: async () => null,
}

const apis: CodeApiNamespace[] = [
	{
		name: 'termgrid',
		description: 'Terminal design APIs',
		namespaces: [
			{
				name: 'canvas',
				description: 'Canvas operations',
				methods: {
					get: {
						description: 'Read the active canvas',
						inputSchema: z.strictObject({}),
						outputSchema: z.strictObject({ cols: z.number(), rows: z.number() }),
						execute: async () => ({ cols: 120, rows: 30 }),
					},
					resize: {
						description: 'Resize a canvas',
						inputSchema: z.strictObject({ cols: z.number(), rows: z.number() }),
						execute: async ({ cols, rows }) => ({ cols, rows }),
					},
				},
			},
		],
	},
]

function toolMessage(agent: Agent): Extract<AgentMessage, { role: 'tool' }> | undefined {
	return agent.snapshot.messages.find(
		(message): message is Extract<AgentMessage, { role: 'tool' }> => message.role === 'tool'
	)
}

function codeAgent(replies: Parameters<typeof createTestLLM>[0], config: {
	codeApis?: CodeApiNamespace[]
	limits?: { maxToolCalls?: number }
	tools?: AgentConfig['tools']
	codeCallOutput?: boolean
} = {}) {
	const test = createTestLLM(replies)
	const agent = new Agent({
		llm: test.llm,
		stream: false,
		presentation: 'code',
		codeRuntime: new InlineCodeRuntime({ limits: config.limits }),
		codeApis: config.codeApis ?? apis,
		...(config.tools ? { tools: config.tools } : {}),
		...(config.codeCallOutput ? { codeCallOutput: true } : {}),
	})
	return { ...test, agent }
}

describe('code APIs', () => {
	it('runs namespaced APIs and records full names', async () => {
		const { agent, bodies } = codeAgent([
			{
				toolCalls: [
					callTool(
						'run_code',
						{
							code: `const canvas = await termgrid.canvas.get()
const resized = await termgrid.canvas.resize({ cols: 80, rows: 20 })
inspect(canvas, resized)`,
							description: 'call code api',
						},
						'call_code'
					),
				],
			},
			{ content: 'done' },
		])
		const calls: string[] = []
		agent.on('toolcall', (event) => calls.push(`${event.name}:${event.nested}`))

		const result = await agent.send('go')

		expect(result.message).toBe('done')
		expect(calls).toEqual([
			'run_code:false',
			'termgrid.canvas.get:true',
			'termgrid.canvas.resize:true',
		])
		expect(toolMessage(agent)?.content).toContain('{"cols":120,"rows":30}')

		const system = bodies[0].messages[0].content as string
		expect(system).toContain('declare const termgrid: {')
		expect(system).toContain('/** Terminal design APIs */')
		expect(system).toContain('/** Read the active canvas */')
		expect(system).toContain('get(): Promise<{')
		expect(system).toContain('resize(args: {')
		expect(system).toContain('cols: number')
		expect(system).not.toContain('declare const tools')

		const code = agent.environment.code!
		expect(code.namespaces).toEqual(['tools', 'termgrid'])
		expect(code.bindings).toEqual([
			'termgrid.canvas.get',
			'termgrid.canvas.resize',
		])

		const trace = agent.trace.turns[0].steps[0].toolCalls
		expect(trace[1]).toMatchObject({
			name: 'termgrid.canvas.get',
			nested: true,
			parentId: 'call_code',
		})
	})

	it('logs each successful call when codeCallOutput is on', async () => {
		const { agent, bodies } = codeAgent(
			[
				{
					toolCalls: [
						callTool(
							'run_code',
							{
								code: `await termgrid.canvas.get()
await termgrid.canvas.resize({ cols: 80, rows: 20 })`,
								description: 'quiet calls',
							},
							'call_code'
						),
					],
				},
				{ content: 'done' },
			],
			{ codeCallOutput: true }
		)

		await agent.send('go')

		expect(toolMessage(agent)?.content).toBe(
			'termgrid.canvas.get: ok\ntermgrid.canvas.resize: ok'
		)
		const system = bodies[0].messages[0].content as string
		expect(system).toContain('Each successful call appends `name: ok`')
	})

	it('shares the tool-call limit with host tools', async () => {
		const { agent } = codeAgent(
			[
				{
					toolCalls: [
						callTool(
							'run_code',
							{
								code: `await termgrid.canvas.get()
await tools.echo({})`,
								description: 'mix calls',
							},
							'call_code'
						),
					],
				},
				{ content: 'done' },
			],
			{
				limits: { maxToolCalls: 1 },
				tools: {
					echo: tool({
						description: 'Echo',
						inputSchema: z.strictObject({}),
						execute: async () => ({ content: 'ok' }),
					}),
				},
			}
		)

		const result = await agent.send('go')

		expect(result.message).toBe('done')
		expect(toolMessage(agent)?.isError).toBe(true)
		expect(toolMessage(agent)?.content).toContain('[tool-limit]')
	})

	it('reports API validation failures as ToolCallError with full names', async () => {
		const { agent } = codeAgent([
			{
				toolCalls: [
					callTool(
						'run_code',
						{
							code: `try {
	await termgrid.canvas.resize({ cols: 'wide', rows: 20 })
} catch (error) {
	inspect(error instanceof ToolCallError, error.toolName)
}`,
							description: 'invalid args',
						},
						'call_code'
					),
				],
			},
			{ content: 'done' },
		])

		await agent.send('go')

		expect(toolMessage(agent)?.content).toBe('true termgrid.canvas.resize')
	})

	it('rejects invalid or reserved names at construction', () => {
		const make = (namespaces: CodeApiNamespace[]) => () =>
			new Agent({
				llm: createTestLLM([]).llm,
				presentation: 'code',
				codeRuntime: new InlineCodeRuntime(),
				codeApis: namespaces,
			})

		expect(make([{ name: 'tools' }])).toThrow(AgentError)
		expect(make([{ name: 'bad-name' }])).toThrow(AgentError)
		expect(make([{ name: 'inspect' }])).toThrow(AgentError)
		expect(
			make([
				{
					name: 'termgrid',
					methods: { canvas: noop },
					namespaces: [{ name: 'canvas', methods: { get: noop } }],
				},
			])
		).toThrow(AgentError)
	})

	it('ignores code APIs in native presentation', () => {
		const { llm } = createTestLLM([])
		const agent = new Agent({
			llm,
			codeApis: [{ name: 'termgrid' }],
		})
		expect(agent.environment.code).toBeNull()
	})
})
