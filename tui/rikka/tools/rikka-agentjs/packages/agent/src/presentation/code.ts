/**
 * code 呈现：run_code 工具与程序内命名空间绑定
 */
import type {
	CodeBindingFunction,
	CodeBindingNamespace,
	CodeBindings,
	CodeRuntime,
	JsonValue,
} from '@rikka-agentjs/code-runtime'
import * as z from 'zod/v4'

import type { CodeApiNamespaceNode, CodeApiRegistry } from '../code-apis'
import type { VirtualFileStore } from '../files/store'
import { ToolExecutionError } from '../tools/execute'
import type { ToolRegistry } from '../tools/registry'
import type { Tool, ToolOutput } from '../types'

export const RUN_CODE_TOOL = 'run_code'
export const RUN_FILE_TOOL = 'run'

/** code 模式只出现在 wire 上、不能进入程序绑定的工具 */
export function codeWireOnlyTools(files: boolean): ReadonlySet<string> {
	return new Set([RUN_CODE_TOOL, ...(files ? [RUN_FILE_TOOL] : [])])
}

export interface RunCodeArgs {
	code: string
	description: string
}

export interface RunFileArgs {
	path: string
	args?: unknown
}

export interface RunCodeToolOptions {
	/** 程序内不可调用的工具名；run_code 始终排除 */
	wireOnlyTools?: Iterable<string>
	/** 每次成功调用向程序输出追加一行 `全名: ok` */
	callOutput?: boolean
}

export interface NestedToolRequest {
	id: string
	name: string
	args: unknown
	signal: AbortSignal
}

export type NestedToolInvoker = (request: NestedToolRequest) => Promise<JsonValue>

const runCodeInput = z.object({
	code: z
		.string()
		.min(1)
		.describe('The JavaScript program. Top-level await is available; call bindings with one object argument'),
	description: z
		.string()
		.min(1)
		.describe(
			'Short active-voice label for this program, 5-10 words, shown in the UI. Examples: "Draw player panel"; "Recolor selected layers"'
		),
})

const runFileInput = z.object({
	path: z.string().min(1).describe('Stored flat file name to execute'),
	args: z.unknown().optional().describe('JSON value exposed as args in the program'),
})

interface BindingContext {
	signal: AbortSignal
	invokeNested: NestedToolInvoker
	nextCallId: () => string
}

function bindingFor(fullName: string, context: BindingContext): CodeBindingFunction {
	return async (raw) => {
		let serialized: string
		try {
			serialized = raw === undefined ? '{}' : JSON.stringify(raw)
		} catch (error) {
			throw new Error(`Arguments for "${fullName}" are not JSON-serializable: ${String(error)}`, {
				cause: error,
			})
		}
		if (serialized === undefined) {
			throw new Error(`Arguments for "${fullName}" are not JSON-serializable`)
		}
		return context.invokeNested({
			id: context.nextCallId(),
			name: fullName,
			args: JSON.parse(serialized),
			signal: context.signal,
		})
	}
}

function namespaceBindings(
	node: CodeApiNamespaceNode,
	context: BindingContext
): CodeBindingNamespace {
	const output = Object.create(null) as CodeBindingNamespace
	for (const method of node.methods) {
		const leaf = method.name.slice(method.name.lastIndexOf('.') + 1)
		output[leaf] = bindingFor(method.name, context)
	}
	for (const child of node.namespaces) {
		output[child.name] = namespaceBindings(child, context)
	}
	return output
}

function buildBindings(
	registry: ToolRegistry,
	codeApis: CodeApiRegistry,
	context: BindingContext,
	wireOnlyTools: ReadonlySet<string>
): CodeBindings {
	const tools = Object.create(null) as CodeBindingNamespace
	for (const name of registry.names()) {
		if (wireOnlyTools.has(name)) continue
		tools[name] = bindingFor(`tools.${name}`, context)
	}
	const bindings: CodeBindings = { tools }
	for (const root of codeApis.tree()) {
		bindings[root.name] = namespaceBindings(root, context)
	}
	return bindings
}

interface ProgramRunner {
	registry: ToolRegistry
	codeApis: CodeApiRegistry
	runtime: CodeRuntime
	invokeNested: NestedToolInvoker
	nextCallId: () => string
	wireOnlyTools: ReadonlySet<string>
	callOutput: boolean
}

async function executeProgram(
	runner: ProgramRunner,
	program: string,
	signal: AbortSignal,
	label: string,
	args?: JsonValue
): Promise<ToolOutput> {
	const bindings = buildBindings(
		runner.registry,
		runner.codeApis,
		{
			signal,
			invokeNested: runner.invokeNested,
			nextCallId: runner.nextCallId,
		},
		runner.wireOnlyTools
	)

	const result = await runner.runtime.run({
		program,
		bindings,
		signal,
		...(args === undefined ? {} : { args }),
		...(runner.callOutput ? { callOutput: true } : {}),
	})
	const logs = result.output.map((entry) => entry.text).join('\n')

	if (result.error) {
		throw new ToolExecutionError(
			[logs, `[${result.error.kind}] ${result.error.message}`]
				.filter((section) => section !== '')
				.join('\n\n')
		)
	}

	const content = result.outputTruncated
		? [logs, '[output truncated]'].filter((section) => section !== '').join('\n\n')
		: logs
	return { content: content === '' ? `(${label} completed with no output)` : content }
}

export function createRunCodeTool(
	registry: ToolRegistry,
	codeApis: CodeApiRegistry,
	runtime: CodeRuntime,
	invokeNested: NestedToolInvoker,
	nextCallId: () => string,
	options: RunCodeToolOptions = {}
): Tool<RunCodeArgs> {
	const runner: ProgramRunner = {
		registry,
		codeApis,
		runtime,
		invokeNested,
		nextCallId,
		wireOnlyTools: new Set([RUN_CODE_TOOL, ...(options.wireOnlyTools ?? [])]),
		callOutput: options.callOutput === true,
	}
	return {
		description:
			'Execute one JavaScript program that can call the declared tools and APIs and select what it returns. '
			+ 'Takes two required arguments: `code`, the program, and `description`, a short active-voice label shown in the UI. '
			+ 'Call bindings as `await tools.name(args)` per the declarations in the system prompt, and show results with inspect(...values).',
		inputSchema: runCodeInput,
		async execute(args, ctx) {
			return executeProgram(runner, args.code, ctx.signal, RUN_CODE_TOOL)
		},
	}
}

export function createRunFileTool(
	store: VirtualFileStore,
	registry: ToolRegistry,
	codeApis: CodeApiRegistry,
	runtime: CodeRuntime,
	invokeNested: NestedToolInvoker,
	nextCallId: () => string,
	options: RunCodeToolOptions = {}
): Tool<RunFileArgs> {
	const runner: ProgramRunner = {
		registry,
		codeApis,
		runtime,
		invokeNested,
		nextCallId,
		wireOnlyTools: codeWireOnlyTools(true),
		callOutput: options.callOutput === true,
	}
	return {
		description:
			'Execute a stored JavaScript file in a fresh sandbox; args is exposed as a global',
		inputSchema: runFileInput,
		async execute(args, ctx) {
			const file = await store.read(args.path)
			const programArgs = args.args === undefined ? {} : (args.args as JsonValue)
			return executeProgram(runner, file.content, ctx.signal, RUN_FILE_TOOL, programArgs)
		},
	}
}
