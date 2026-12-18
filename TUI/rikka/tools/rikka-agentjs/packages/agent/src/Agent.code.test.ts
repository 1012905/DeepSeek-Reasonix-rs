import type {
	CodeBindingFunction,
	CodeRunRequest,
	CodeRunResult,
	CodeRuntime,
} from '@rikka-agentjs/code-runtime'
import * as z from 'zod/v4'
import { describe, expect, it, vi } from 'vitest'

import { Agent } from './Agent'
import { callTool, createTestLLM } from './testing/mock'
import type { FakeReply } from './testing/mock'
import { tool } from './tools/registry'
import type { AgentConfig, AgentMessage, Tool } from './types'

class FakeCodeRuntime implements CodeRuntime {
	readonly language = 'javascript' as const
	readonly isolation = 'inline' as const
	readonly retainsState = false
	readonly requests: CodeRunRequest[] = []
	private readonly handler: (request: CodeRunRequest) => Promise<CodeRunResult>

	constructor(handler: (request: CodeRunRequest) => Promise<CodeRunResult>) {
		this.handler = handler
	}

	run(request: CodeRunRequest): Promise<CodeRunResult> {
		this.requests.push(request)
		return this.handler(request)
	}

	async dispose(): Promise<void> {}
}

function toolsOf(bindings: CodeRunRequest['bindings']): Record<string, CodeBindingFunction> {
	return bindings.tools as unknown as Record<string, CodeBindingFunction>
}

function echoTool(
	execute: Tool<{ text: string }>['execute'] = vi.fn(async ({ text }: { text: string }) => ({
		content: `echo:${text}`,
		value: { echoed: text },
	}))
) {
	return tool({
		description: 'Echo a value',
		inputSchema: z.object({ text: z.string() }),
		outputSchema: z.object({ echoed: z.string() }),
		execute,
	})
}

function codeAgent(
	runtime: CodeRuntime,
	replies: FakeReply[],
	config: Partial<AgentConfig> = {}
) {
	const test = createTestLLM(replies)
	const agent = new Agent({
		llm: test.llm,
		stream: false,
		presentation: 'code',
		codeRuntime: runtime,
		...config,
	})
	return { ...test, agent }
}

function toolMessage(agent: Agent): Extract<AgentMessage, { role: 'tool' }> | undefined {
	return agent.snapshot.messages.find(
		(message): message is Extract<AgentMessage, { role: 'tool' }> => message.role === 'tool'
	)
}

describe('code presentation', () => {
	it('projects only run_code and executes nested bindings', async () => {
		const runtime = new FakeCodeRuntime(async (request) => {
			const value = await toolsOf(request.bindings).echo({ text: 'hi' })
			return {
				value,
				output: [{ type: 'text', text: `echoed ${JSON.stringify(value)}` }],
			}
		})
		const { agent, bodies } = codeAgent(
			runtime,
			[
				{
					toolCalls: [
						callTool(
							'run_code',
							{ code: 'return await tools.echo({ text: "hi" })', description: 'echo once' },
							'call_code'
						),
					],
				},
				{ content: 'done' },
			],
			{ tools: { echo: echoTool() } }
		)
		const calls: string[] = []
		const nested: { id: string; parentId?: string }[] = []
		agent.on('toolcall', (event) => {
			calls.push(`${event.name}:${event.nested}`)
			if (event.nested) nested.push({ id: event.id, parentId: event.parentId })
		})

		const result = await agent.send('go')

		expect(result.message).toBe('done')
		const wireTools = bodies[0].tools as { function: { name: string } }[]
		expect(wireTools).toHaveLength(1)
		expect(wireTools[0].function.name).toBe('run_code')
		expect(runtime.requests).toHaveLength(1)
		expect(Object.keys(runtime.requests[0].bindings.tools)).toEqual(['echo'])
		expect(calls).toEqual(['run_code:false', 'tools.echo:true'])
		expect(nested).toHaveLength(1)
		expect(nested[0].parentId).toBe('call_code')
		expect(toolMessage(agent)).toMatchObject({
			content: 'echoed {"echoed":"hi"}',
		})
		expect(toolMessage(agent)?.isError).toBeUndefined()
		expect(agent.snapshot.messages.map((message) => message.role)).toEqual([
			'user',
			'assistant',
			'tool',
			'assistant',
		])

		const system = bodies[0].messages[0].content as string
		expect(system).toContain('## Code mode')
		expect(system).not.toContain('## Virtual files')
		expect(system).toContain('echo(args:')
		expect(system).not.toContain('run_code(args')
	})

	it('returns runtime failures with captured logs', async () => {
		const runtime = new FakeCodeRuntime(async () => ({
			output: [{ type: 'text', text: 'partial log' }],
			error: { kind: 'exception', message: 'boom' },
		}))
		const { agent } = codeAgent(
			runtime,
			[
				{
					toolCalls: [
						callTool(
							'run_code',
							{ code: 'throw new Error("boom")', description: 'fail' },
							'call_code'
						),
					],
				},
				{ content: 'recovered' },
			],
			{ tools: { echo: echoTool() } }
		)

		const result = await agent.send('go')

		expect(result.message).toBe('recovered')
		expect(toolMessage(agent)).toMatchObject({
			isError: true,
			content: 'partial log\n\n[exception] boom',
		})
	})

	it('surfaces nested tool failures to the program', async () => {
		const runtime = new FakeCodeRuntime(async (request) => {
			try {
				await toolsOf(request.bindings).echo({ text: 'hi' })
			} catch (error) {
				return {
					output: [],
					error: { kind: 'exception', message: (error as Error).message },
				}
			}
			return { output: [] }
		})
		const { agent } = codeAgent(
			runtime,
			[
				{
					toolCalls: [
						callTool(
							'run_code',
							{ code: 'await tools.echo({ text: "hi" })', description: 'echo' },
							'call_code'
						),
					],
				},
				{ content: 'ok' },
			],
			{
				tools: {
					echo: echoTool(async () => {
						throw new Error('nope')
					}),
				},
			}
		)

		await agent.send('go')

		expect(toolMessage(agent)).toMatchObject({
			isError: true,
			content: '[exception] Tool "echo" failed: nope',
		})
	})

	it('routes nested destructive calls through approval', async () => {
		const approve = vi.fn(async () => false)
		const runtime = new FakeCodeRuntime(async (request) => {
			try {
				await toolsOf(request.bindings).echo({ text: 'hi' })
			} catch (error) {
				return {
					output: [],
					error: { kind: 'exception', message: (error as Error).message },
				}
			}
			return { output: [] }
		})
		const execute = vi.fn(async () => ({ content: 'never' }))
		const destructive = tool({
			description: 'Echo a value',
			inputSchema: z.object({ text: z.string() }),
			destructive: true,
			execute,
		})
		const { agent } = codeAgent(
			runtime,
			[
				{
					toolCalls: [
						callTool(
							'run_code',
							{ code: 'await tools.echo({ text: "hi" })', description: 'echo' },
							'call_code'
						),
					],
				},
				{ content: 'ok' },
			],
			{ tools: { echo: destructive }, approve }
		)

		await agent.send('go')

		expect(approve).toHaveBeenCalledWith(
			expect.objectContaining({ tool: 'echo', args: { text: 'hi' } })
		)
		expect(execute).not.toHaveBeenCalled()
		expect(toolMessage(agent)).toMatchObject({
			isError: true,
			content: '[exception] User denied execution',
		})
	})

	it('marks truncated output', async () => {
		const runtime = new FakeCodeRuntime(async () => ({
			output: [{ type: 'text', text: 'long' }],
			outputTruncated: true,
		}))
		const { agent } = codeAgent(
			runtime,
			[
				{
					toolCalls: [
						callTool(
							'run_code',
							{ code: 'console.log("long")', description: 'log' },
							'call_code'
						),
					],
				},
				{ content: 'ok' },
			],
			{ tools: { echo: echoTool() } }
		)

		await agent.send('go')

		expect(toolMessage(agent)).toMatchObject({
			content: 'long\n\n[output truncated]',
		})
	})

	it('reports programs without output', async () => {
		const runtime = new FakeCodeRuntime(async () => ({ output: [] }))
		const { agent } = codeAgent(
			runtime,
			[
				{
					toolCalls: [
						callTool('run_code', { code: '1 + 1', description: 'noop' }, 'call_code'),
					],
				},
				{ content: 'ok' },
			],
			{ tools: { echo: echoTool() } }
		)

		await agent.send('go')

		expect(toolMessage(agent)).toMatchObject({
			content: '(run_code completed with no output)',
		})
	})

	it('supports code mode without host tools', async () => {
		const runtime = new FakeCodeRuntime(async () => ({ output: [] }))
		const { agent, bodies } = codeAgent(runtime, [{ content: 'ok' }])

		await agent.send('go')

		const system = bodies[0].messages[0].content as string
		expect(system).not.toContain('declare const tools')
		expect(agent.snapshot.messages.map((message) => message.role)).toEqual([
			'user',
			'assistant',
		])
	})

	it('runs multiple nested calls across steps', async () => {
		let runIndex = 0
		const runtime = new FakeCodeRuntime(async (request) => {
			const calls = runIndex === 0 ? ['a', 'b'] : ['c']
			runIndex += 1
			const values: unknown[] = []
			for (const text of calls) {
				values.push(await toolsOf(request.bindings).echo({ text }))
			}
			return { output: [{ type: 'text', text: JSON.stringify(values) }] }
		})
		const { agent } = codeAgent(
			runtime,
			[
				{
					toolCalls: [
						callTool(
							'run_code',
							{ code: 'echo twice', description: 'two echoes' },
							'call_1'
						),
					],
				},
				{
					toolCalls: [
						callTool('run_code', { code: 'echo once', description: 'one echo' }, 'call_2'),
					],
				},
				{ content: 'done' },
			],
			{ tools: { echo: echoTool() } }
		)
		const calls: string[] = []
		agent.on('toolcall', (event) => calls.push(`${event.name}:${event.nested}`))

		const result = await agent.send('go')

		expect(result.message).toBe('done')
		expect(runtime.requests).toHaveLength(2)
		expect(calls).toEqual([
			'run_code:false',
			'tools.echo:true',
			'tools.echo:true',
			'run_code:false',
			'tools.echo:true',
		])
		expect(agent.snapshot.messages.filter((message) => message.role === 'tool')).toHaveLength(
			2
		)
	})
})
