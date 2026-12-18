import type { CodeRunRequest, CodeRunResult, CodeRuntime } from '@rikka-agentjs/code-runtime'
import * as z from 'zod/v4'
import { describe, expect, it } from 'vitest'

import { CodeApiRegistry } from '../code-apis'
import { VirtualFileStore } from '../files/store'
import { ToolRegistry, tool } from '../tools/registry'
import type { ToolContext } from '../types'
import { RUN_CODE_TOOL, RUN_FILE_TOOL, createRunCodeTool, createRunFileTool } from './code'

const DEFAULT_RESULT: CodeRunResult = { output: [{ type: 'text', text: 'ok' }] }

class FakeRuntime implements CodeRuntime {
	readonly language = 'javascript' as const
	readonly isolation = 'inline' as const
	readonly retainsState = false
	readonly requests: CodeRunRequest[] = []
	private readonly handler: (request: CodeRunRequest) => CodeRunResult | Promise<CodeRunResult>

	constructor(
		handler: (request: CodeRunRequest) => CodeRunResult | Promise<CodeRunResult> = () =>
			DEFAULT_RESULT
	) {
		this.handler = handler
	}

	run(request: CodeRunRequest): Promise<CodeRunResult> {
		this.requests.push(request)
		return Promise.resolve(this.handler(request))
	}

	async dispose(): Promise<void> {}
}

function echoTool() {
	return tool({
		description: 'Echo',
		inputSchema: z.object({ text: z.string() }),
		async execute(args) {
			return { content: args.text }
		},
	})
}

function setup(runtime = new FakeRuntime()) {
	const registry = new ToolRegistry()
	registry.register('echo', echoTool())
	registry.register(RUN_FILE_TOOL, echoTool())
	registry.register(RUN_CODE_TOOL, echoTool())
	const store = new VirtualFileStore()
	const ctx: ToolContext = { signal: new AbortController().signal, callId: 'call' }
	return { runtime, registry, store, ctx }
}

function bindingsOf(request: CodeRunRequest): Record<string, unknown> {
	return request.bindings.tools as unknown as Record<string, unknown>
}

describe('run tools', () => {
	it('excludes run and run_code from program bindings when files are enabled', async () => {
		const { runtime, registry, ctx } = setup()
		const runCode = createRunCodeTool(
			registry,
			new CodeApiRegistry(),
			runtime,
			async () => null,
			() => 'call',
			{ wireOnlyTools: [RUN_FILE_TOOL] }
		)

		await runCode.execute({ code: 'return 1', description: 'test' }, ctx)

		expect(runtime.requests[0].program).toBe('return 1')
		expect(runtime.requests[0].args).toBeUndefined()
		const bindings = bindingsOf(runtime.requests[0])
		expect(bindings).toHaveProperty('echo')
		expect(bindings).not.toHaveProperty(RUN_FILE_TOOL)
		expect(bindings).not.toHaveProperty(RUN_CODE_TOOL)
	})

	it('keeps a host tool named run when files are disabled', async () => {
		const { runtime, registry, ctx } = setup()
		const runCode = createRunCodeTool(
			registry,
			new CodeApiRegistry(),
			runtime,
			async () => null,
			() => 'call'
		)

		await runCode.execute({ code: 'return 1', description: 'test' }, ctx)

		const bindings = bindingsOf(runtime.requests[0])
		expect(bindings).toHaveProperty(RUN_FILE_TOOL)
		expect(bindings).not.toHaveProperty(RUN_CODE_TOOL)
	})

	it('runs a stored file with args and host bindings', async () => {
		const { runtime, registry, store, ctx } = setup()
		await store.write('a.js', 'return args.value')
		const run = createRunFileTool(
			store,
			registry,
			new CodeApiRegistry(),
			runtime,
			async () => null,
			() => 'call'
		)

		const result = await run.execute({ path: 'a.js', args: { value: 7 } }, ctx)

		expect(result.content).toBe('ok')
		expect(runtime.requests[0]).toMatchObject({
			program: 'return args.value',
			args: { value: 7 },
		})
		const bindings = bindingsOf(runtime.requests[0])
		expect(bindings).toHaveProperty('echo')
		expect(bindings).not.toHaveProperty(RUN_FILE_TOOL)
		expect(bindings).not.toHaveProperty(RUN_CODE_TOOL)
	})

	it('defaults run args to an empty object', async () => {
		const { runtime, registry, store, ctx } = setup()
		await store.write('a.js', 'return 1')
		const run = createRunFileTool(
			store,
			registry,
			new CodeApiRegistry(),
			runtime,
			async () => null,
			() => 'call'
		)

		await run.execute({ path: 'a.js' }, ctx)

		expect(runtime.requests[0].args).toEqual({})
	})

	it('rejects missing files before running', async () => {
		const { runtime, registry, store, ctx } = setup()
		const run = createRunFileTool(
			store,
			registry,
			new CodeApiRegistry(),
			runtime,
			async () => null,
			() => 'call'
		)

		await expect(run.execute({ path: 'missing.js' }, ctx)).rejects.toThrow('not found')
		expect(runtime.requests).toHaveLength(0)
	})

	it('surfaces runtime errors with captured output', async () => {
		const runtime = new FakeRuntime(() => ({
			output: [{ type: 'text', text: 'before' }],
			error: { kind: 'exception', message: 'boom' },
		}))
		const { registry, store, ctx } = setup(runtime)
		await store.write('a.js', 'throw new Error("boom")')
		const run = createRunFileTool(
			store,
			registry,
			new CodeApiRegistry(),
			runtime,
			async () => null,
			() => 'call'
		)

		await expect(run.execute({ path: 'a.js' }, ctx)).rejects.toThrow('[exception] boom')
	})

	it('labels empty run and run_code output', async () => {
		const runtime = new FakeRuntime(() => ({ output: [] }))
		const { registry, store, ctx } = setup(runtime)
		await store.write('a.js', 'return 1')
		const run = createRunFileTool(
			store,
			registry,
			new CodeApiRegistry(),
			runtime,
			async () => null,
			() => 'call'
		)

		await expect(run.execute({ path: 'a.js' }, ctx)).resolves.toMatchObject({
			content: '(run completed with no output)',
		})

		const runCode = createRunCodeTool(
			registry,
			new CodeApiRegistry(),
			runtime,
			async () => null,
			() => 'call'
		)
		await expect(
			runCode.execute({ code: 'return 1', description: 'test' }, ctx)
		).resolves.toMatchObject({ content: '(run_code completed with no output)' })
	})
})
