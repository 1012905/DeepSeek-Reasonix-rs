/**
 * 工具执行管线：JSON 解析、zod 校验、审批、执行与错误归一
 */
import type { JsonValue } from '@rikka-agentjs/code-runtime'

import type { CodeApiRegistry } from '../code-apis'
import { abortError, errorMessage, isAbortError } from '../utils'
import type { ApprovalRequest, Tool, ToolOutput } from '../types'
import type { ToolRegistry } from './registry'

export interface ToolCallInput {
	id: string
	name: string
	arguments: string
}

export interface ToolCallExecution {
	id: string
	name: string
	arguments: unknown
	content: string
	value?: JsonValue
	isError: boolean
	durationMs: number
}

export interface ToolCallHooks {
	signal: AbortSignal
	approve?: (request: ApprovalRequest) => Promise<boolean>
}

/** 工具主动返回的失败内容，Agent 直接作为 tool 结果使用，不再追加前缀 */
export class ToolExecutionError extends Error {
	readonly content: string

	constructor(content: string) {
		super(content)
		this.name = 'ToolExecutionError'
		this.content = content
	}
}

function failure(
	call: ToolCallInput,
	content: string,
	args: unknown,
	durationMs: number
): ToolCallExecution {
	return { id: call.id, name: call.name, arguments: args, content, isError: true, durationMs }
}

function normalizeOutput(output: ToolOutput): { content: string; value?: JsonValue } {
	const value = output.value
	const content = output.content ?? (value === undefined ? '' : JSON.stringify(value))
	return { content, value }
}

type ValidationOutcome =
	| { ok: true; args: unknown }
	| { ok: false; result: ToolCallExecution }

/** 校验异常按参数错误回传，避免单个坏 schema 打断整轮并留下悬空 tool_calls */
function validateArguments(
	definition: Pick<Tool, 'inputSchema'>,
	call: ToolCallInput,
	raw: unknown,
	startedAt: number,
	label = 'tool'
): ValidationOutcome {
	try {
		const validation = definition.inputSchema.safeParse(raw)
		if (!validation.success) {
			const issues = validation.error.issues
				.map((issue) => `${issue.path.join('.') || '(root)'}: ${issue.message}`)
				.join('; ')
			return {
				ok: false,
				result: failure(
					call,
					`Invalid arguments for ${label} "${call.name}": ${issues}`,
					raw,
					Date.now() - startedAt
				),
			}
		}
		return { ok: true, args: validation.data }
	} catch (error) {
		return {
			ok: false,
			result: failure(
				call,
				`Invalid arguments for ${label} "${call.name}": ${errorMessage(error)}`,
				raw,
				Date.now() - startedAt
			),
		}
	}
}

export async function executeToolCall(
	registry: ToolRegistry,
	call: ToolCallInput,
	hooks: ToolCallHooks
): Promise<ToolCallExecution> {
	const startedAt = Date.now()
	const definition = registry.get(call.name)
	if (!definition) {
		return failure(call, `Unknown tool "${call.name}"`, undefined, Date.now() - startedAt)
	}

	let raw: unknown
	try {
		raw = call.arguments.trim() === '' ? {} : JSON.parse(call.arguments)
	} catch (error) {
		return failure(
			call,
			`Invalid JSON arguments for tool "${call.name}": ${errorMessage(error)}`,
			call.arguments,
			Date.now() - startedAt
		)
	}

	const validation = validateArguments(definition, call, raw, startedAt)
	if (!validation.ok) return validation.result
	const args: unknown = validation.args

	if (definition.destructive && hooks.approve) {
		if (hooks.signal.aborted) throw abortError()
		let approved: boolean
		try {
			approved = await hooks.approve({
				id: call.id,
				tool: call.name,
				args,
				description: definition.description,
			})
		} catch (error) {
			if (isAbortError(error)) throw error
			return failure(
				call,
				`Approval failed for tool "${call.name}": ${errorMessage(error)}`,
				args,
				Date.now() - startedAt
			)
		}
		if (!approved) {
			return failure(call, 'User denied execution', args, Date.now() - startedAt)
		}
		if (hooks.signal.aborted) throw abortError()
	}

	try {
		const output = await definition.execute(args, { signal: hooks.signal, callId: call.id })
		const normalized = normalizeOutput(output)
		return {
			id: call.id,
			name: call.name,
			arguments: args,
			content: normalized.content,
			...(normalized.value === undefined ? {} : { value: normalized.value }),
			isError: false,
			durationMs: Date.now() - startedAt,
		}
	} catch (error) {
		if (isAbortError(error)) throw error
		const content =
			error instanceof ToolExecutionError
				? error.content
				: `Tool "${call.name}" failed: ${errorMessage(error)}`
		return failure(call, content, args, Date.now() - startedAt)
	}
}

/** code 命名空间方法：与工具共用校验与错误归一，不走审批 */
export async function executeCodeApiCall(
	registry: CodeApiRegistry,
	call: ToolCallInput,
	hooks: ToolCallHooks
): Promise<ToolCallExecution> {
	const startedAt = Date.now()
	const definition = registry.get(call.name)
	if (!definition) {
		return failure(call, `Unknown code API "${call.name}"`, undefined, Date.now() - startedAt)
	}

	let raw: unknown
	try {
		raw = call.arguments.trim() === '' ? {} : JSON.parse(call.arguments)
	} catch (error) {
		return failure(
			call,
			`Invalid JSON arguments for code API "${call.name}": ${errorMessage(error)}`,
			call.arguments,
			Date.now() - startedAt
		)
	}

	const validation = validateArguments(definition, call, raw, startedAt, 'code API')
	if (!validation.ok) return validation.result
	const args: unknown = validation.args

	try {
		const value = await definition.execute(args, { signal: hooks.signal, callId: call.id })
		return {
			id: call.id,
			name: call.name,
			arguments: args,
			content: value === undefined ? 'undefined' : (JSON.stringify(value) ?? 'undefined'),
			...(value === undefined ? {} : { value }),
			isError: false,
			durationMs: Date.now() - startedAt,
		}
	} catch (error) {
		if (isAbortError(error)) throw error
		return failure(
			call,
			`Code API "${call.name}" failed: ${errorMessage(error)}`,
			args,
			Date.now() - startedAt
		)
	}
}
