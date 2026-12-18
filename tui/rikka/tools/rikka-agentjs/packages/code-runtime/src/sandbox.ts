/**
 * 共用执行内核：AsyncFunction 执行、inspect 与 console 捕获、限额与错误归一
 */
import type { WorkerRunLimits } from './protocol'
import type {
	CodeBindingFunction,
	CodeBindingNamespace,
	CodeBindings,
	CodeRunErrorKind,
	CodeRunLimits,
	CodeRunOutput,
	CodeRunResult,
	JsonValue,
} from './types'

export const DEFAULT_TIMEOUT_MS = 30_000
export const MAX_TIMEOUT_MS = 120_000
export const DEFAULT_MAX_TOOL_CALLS = 200
export const MAX_TOOL_CALLS = 500
export const DEFAULT_MAX_OUTPUT_BYTES = 64 * 1024
export const MAX_OUTPUT_BYTES = 256 * 1024
export const DEFAULT_MAX_VALUE_BYTES = 256 * 1024
export const MAX_VALUE_BYTES = 1024 * 1024
export const PROGRAM_BYTES_LIMIT = 128 * 1024
export const ARGS_BYTES_LIMIT = 128 * 1024

const encoder = new TextEncoder()

export class ToolCallError extends Error {
	readonly toolName: string

	constructor(toolName: string, message: string, options?: ErrorOptions) {
		super(message, options)
		this.name = 'ToolCallError'
		this.toolName = toolName
	}
}

class SandboxFailure extends Error {
	readonly kind: CodeRunErrorKind

	constructor(kind: CodeRunErrorKind, message: string, options?: ErrorOptions) {
		super(message, options)
		this.name = 'SandboxFailure'
		this.kind = kind
	}
}

export function byteLength(text: string): number {
	return encoder.encode(text).length
}

function truncateToBytes(text: string, maxBytes: number): string {
	if (maxBytes <= 0) return ''
	let used = 0
	let result = ''
	for (const char of text) {
		const size = codePointBytes(char.codePointAt(0)!)
		if (used + size > maxBytes) break
		used += size
		result += char
	}
	return result
}

function codePointBytes(codePoint: number): number {
	if (codePoint < 0x80) return 1
	if (codePoint < 0x800) return 2
	if (codePoint < 0x10000) return 3
	return 4
}

/** 逐条追加输出；超过字节上限后截断并停止继续接收 */
export class OutputCollector {
	private readonly maxBytes: number
	private readonly emit: ((text: string) => void) | undefined
	private readonly texts: string[] = []
	private usedBytes = 0
	private isTruncated = false

	constructor(maxBytes: number, emit?: (text: string) => void) {
		this.maxBytes = maxBytes
		this.emit = emit
	}

	append(text: string): void {
		if (this.isTruncated) return
		const separator = this.texts.length === 0 ? 0 : 1
		const available = this.maxBytes - this.usedBytes - separator
		if (available < 0) {
			this.isTruncated = true
			return
		}
		const size = byteLength(text)
		if (size <= available) {
			this.texts.push(text)
			this.usedBytes += separator + size
			this.emit?.(text)
			return
		}
		const partial = truncateToBytes(text, available)
		if (partial !== '') {
			this.texts.push(partial)
			this.usedBytes += separator + byteLength(partial)
			this.emit?.(partial)
		}
		this.isTruncated = true
	}

	get output(): CodeRunOutput[] {
		return this.texts.map((text) => ({ type: 'text', text }))
	}

	get truncated(): boolean {
		return this.isTruncated
	}
}

/** 可暂停的倒计时；工具 RPC 与审批等待期间停表 */
export class Countdown {
	private remainingMs: number
	private timer: ReturnType<typeof setTimeout> | null = null
	private startedAt = 0
	private readonly onExpire: () => void

	constructor(ms: number, onExpire: () => void) {
		this.remainingMs = ms
		this.onExpire = onExpire
	}

	start(): void {
		if (this.timer !== null) return
		this.startedAt = Date.now()
		this.schedule()
	}

	pause(): void {
		if (this.timer === null) return
		clearTimeout(this.timer)
		this.timer = null
		this.remainingMs = Math.max(0, this.remainingMs - (Date.now() - this.startedAt))
	}

	resume(): void {
		if (this.timer !== null) return
		this.startedAt = Date.now()
		this.schedule()
	}

	stop(): void {
		if (this.timer === null) return
		clearTimeout(this.timer)
		this.timer = null
	}

	private schedule(): void {
		this.timer = setTimeout(
			() => {
				this.timer = null
				this.onExpire()
			},
			Math.max(0, this.remainingMs)
		)
	}
}

function clampLimit(value: number, max: number): number {
	return Number.isFinite(value) ? Math.min(Math.max(Math.floor(value), 1), max) : max
}

export function resolveLimits(
	defaults?: CodeRunLimits,
	overrides?: CodeRunLimits
): WorkerRunLimits {
	return {
		maxToolCalls: clampLimit(
			overrides?.maxToolCalls ?? defaults?.maxToolCalls ?? DEFAULT_MAX_TOOL_CALLS,
			MAX_TOOL_CALLS
		),
		maxOutputBytes: clampLimit(
			overrides?.maxOutputBytes ?? defaults?.maxOutputBytes ?? DEFAULT_MAX_OUTPUT_BYTES,
			MAX_OUTPUT_BYTES
		),
		maxValueBytes: clampLimit(
			overrides?.maxValueBytes ?? defaults?.maxValueBytes ?? DEFAULT_MAX_VALUE_BYTES,
			MAX_VALUE_BYTES
		),
	}
}

export function resolveTimeout(defaults?: number, overrides?: number): number {
	const value = overrides ?? defaults ?? DEFAULT_TIMEOUT_MS
	return Number.isFinite(value)
		? Math.min(Math.max(Math.floor(value), 1), MAX_TIMEOUT_MS)
		: MAX_TIMEOUT_MS
}

export function validateProgram(program: string): CodeRunResult | null {
	const bytes = byteLength(program)
	if (bytes <= PROGRAM_BYTES_LIMIT) return null
	return failure(
		'exception',
		`Program is ${bytes} bytes; the limit is ${PROGRAM_BYTES_LIMIT} bytes`
	)
}

export function validateArgs(args: JsonValue | undefined): CodeRunResult | null {
	if (args === undefined) return null
	const bytes = byteLength(JSON.stringify(args))
	if (bytes <= ARGS_BYTES_LIMIT) return null
	return failure('exception', `Args are ${bytes} bytes; the limit is ${ARGS_BYTES_LIMIT} bytes`)
}

export function failure(
	kind: CodeRunErrorKind,
	message: string,
	output: CodeRunOutput[] = [],
	outputTruncated = false
): CodeRunResult {
	return {
		output,
		...(outputTruncated ? { outputTruncated: true } : {}),
		error: { kind, message },
	}
}

const IDENTIFIER = /^[A-Za-z_$][A-Za-z0-9_$]*$/
/** 原型相关键不能进入命名空间树 */
const FORBIDDEN_SEGMENTS = new Set(['__proto__', 'prototype', 'constructor'])
/** 根级保留名：程序参数里已经占用的标识符 */
const RESERVED_ROOTS = new Set(['inspect', 'console', 'ToolCallError'])
/** 根名会成为 AsyncFunction 形参，严格模式下这些词不能作参数名 */
const RESERVED_WORDS = new Set([
	'arguments',
	'await',
	'break',
	'case',
	'catch',
	'class',
	'const',
	'continue',
	'debugger',
	'default',
	'delete',
	'do',
	'else',
	'enum',
	'eval',
	'export',
	'extends',
	'false',
	'finally',
	'for',
	'function',
	'if',
	'implements',
	'import',
	'in',
	'instanceof',
	'interface',
	'let',
	'new',
	'null',
	'package',
	'private',
	'protected',
	'public',
	'return',
	'static',
	'super',
	'switch',
	'this',
	'throw',
	'true',
	'try',
	'typeof',
	'var',
	'void',
	'while',
	'with',
	'yield',
])

/** 命名空间段名：全名用点号拼接，段内不能再含点号 */
export function isValidBindingSegment(name: string): boolean {
	return name.length > 0 && !name.includes('.') && !FORBIDDEN_SEGMENTS.has(name)
}

/** 根命名空间名会成为程序参数，必须是合法且未被占用的标识符 */
export function isValidBindingRootName(name: string): boolean {
	return (
		IDENTIFIER.test(name) &&
		!FORBIDDEN_SEGMENTS.has(name) &&
		!RESERVED_ROOTS.has(name) &&
		!RESERVED_WORDS.has(name)
	)
}

export function flattenBindings(bindings: CodeBindings): Record<string, CodeBindingFunction> {
	const flat = Object.create(null) as Record<string, CodeBindingFunction>
	const walk = (node: CodeBindingNamespace, parent: string): void => {
		for (const [name, value] of Object.entries(node)) {
			if (!isValidBindingSegment(name)) {
				throw new Error(`Binding name "${name}" is not allowed`)
			}
			const full = parent ? `${parent}.${name}` : name
			if (typeof value === 'function') {
				if (!parent) throw new Error(`Binding "${name}" must be inside a namespace`)
				flat[full] = value as CodeBindingFunction
				continue
			}
			if (!value || typeof value !== 'object') {
				throw new Error(`Invalid binding "${full}"`)
			}
			if (!parent && !isValidBindingRootName(name)) {
				throw new Error(`Binding namespace "${name}" is invalid or reserved`)
			}
			walk(value, full)
		}
	}
	walk(bindings, '')
	return flat
}

/** 全名映射还原成程序可见的命名空间树 */
export function buildBindingRoot(
	bindings: Record<string, CodeBindingFunction>
): CodeBindingNamespace {
	const root = Object.create(null) as CodeBindingNamespace
	for (const [full, execute] of Object.entries(bindings)) {
		const parts = full.split('.')
		if (parts.length < 2) throw new Error(`Binding "${full}" must include a namespace`)
		let node = root
		for (let index = 0; index < parts.length - 1; index += 1) {
			const part = parts[index]
			const current = node[part]
			if (current === undefined) {
				const next = Object.create(null) as CodeBindingNamespace
				node[part] = next
				node = next
				continue
			}
			if (typeof current === 'function') {
				throw new Error(`Binding "${full}" conflicts with "${parts.slice(0, index + 1).join('.')}"`)
			}
			node = current
		}
		const leaf = parts[parts.length - 1]
		if (node[leaf] !== undefined) throw new Error(`Duplicate binding "${full}"`)
		node[leaf] = execute
	}
	return root
}

export function errorMessage(error: unknown): string {
	return error instanceof Error ? error.message : String(error)
}

type AsyncFunctionConstructor = new (
	...params: string[]
) => (...args: unknown[]) => Promise<unknown>

function createProgram(
	program: string,
	names: readonly string[],
	withArgs: boolean
): (...args: unknown[]) => Promise<unknown> {
	const AsyncFunction = Object.getPrototypeOf(async function () {})
		.constructor as AsyncFunctionConstructor
	return new AsyncFunction(
		...names,
		'inspect',
		'console',
		'ToolCallError',
		...(withArgs ? ['args'] : []),
		`'use strict';\n${program}`
	)
}

export interface CheckProgramSyntaxOptions {
	/** 以 run 文件程序的形态编译，额外注入 args 形参 */
	args?: boolean
}

/** 只编译不执行；成功返回 null，失败返回错误消息 */
export function checkProgramSyntax(
	program: string,
	rootNames: readonly string[] = [],
	options: CheckProgramSyntaxOptions = {}
): string | null {
	if (options.args && rootNames.includes('args')) {
		return 'Binding namespace "args" conflicts with run args'
	}
	try {
		createProgram(program, rootNames, options.args === true)
		return null
	} catch (error) {
		return errorMessage(error)
	}
}

function formatValue(value: unknown): string {
	if (typeof value === 'string') return value
	return safeStringify(value)
}

function safeStringify(value: unknown): string {
	if (value === undefined) return 'undefined'
	if (typeof value === 'bigint') return `${value.toString()}n`
	if (typeof value === 'function') return `[Function ${value.name || 'anonymous'}]`
	if (typeof value === 'symbol') return value.toString()
	const seen = new WeakSet<object>()
	try {
		const text = JSON.stringify(value, (_key, item: unknown) => {
			if (typeof item === 'bigint') return `${item.toString()}n`
			if (typeof item === 'function') return `[Function ${item.name || 'anonymous'}]`
			if (typeof item === 'symbol') return item.toString()
			if (typeof item === 'object' && item !== null) {
				if (seen.has(item)) return '[Circular]'
				seen.add(item)
			}
			return item
		})
		return text ?? 'undefined'
	} catch {
		return '[Unserializable]'
	}
}

function createConsole(collector: OutputCollector): {
	log: (...values: unknown[]) => void
	info: (...values: unknown[]) => void
	warn: (...values: unknown[]) => void
	error: (...values: unknown[]) => void
} {
	const write = (...values: unknown[]): void => {
		collector.append(values.map(formatValue).join(' '))
	}
	return { log: write, info: write, warn: write, error: write }
}

function serializeValue(value: unknown, maxBytes: number): JsonValue | undefined {
	if (value === undefined) return undefined
	let serialized: string | undefined
	try {
		serialized = JSON.stringify(value)
	} catch (error) {
		throw new SandboxFailure(
			'invalid-output',
			`Return value is not JSON-serializable: ${errorMessage(error)}`,
			{ cause: error }
		)
	}
	if (serialized === undefined) {
		throw new SandboxFailure('invalid-output', 'Return value is not JSON-serializable')
	}
	if (byteLength(serialized) > maxBytes) {
		throw new SandboxFailure('output-limit', `Return value exceeded ${maxBytes} bytes`)
	}
	return JSON.parse(serialized) as JsonValue
}

function normalizeError(error: unknown): { kind: CodeRunErrorKind; message: string } {
	if (error instanceof SandboxFailure) return { kind: error.kind, message: error.message }
	if (error instanceof Error) return { kind: 'exception', message: error.message || error.name }
	return { kind: 'exception', message: String(error) }
}

export interface SandboxRunOptions {
	program: string
	/** 全名 → 方法，如 tools.echo、termgrid.canvas.get */
	bindings: Record<string, CodeBindingFunction>
	limits: WorkerRunLimits
	collector: OutputCollector
	/** 提供时向程序注入 args 形参 */
	args?: JsonValue
	/** 每次成功调用向 output 追加一行 `全名: ok` */
	callOutput?: boolean
}

export async function runSandbox(options: SandboxRunOptions): Promise<CodeRunResult> {
	const { program, bindings, limits, collector, args, callOutput } = options
	const withArgs = args !== undefined
	const toolLimitMessage = `Tool call limit of ${limits.maxToolCalls} exceeded`
	let toolLimitExceeded = false
	let toolCalls = 0

	const wrapped = Object.create(null) as Record<string, CodeBindingFunction>
	for (const [name, execute] of Object.entries(bindings)) {
		wrapped[name] = async (args: unknown) => {
			if (toolLimitExceeded) throw new Error(toolLimitMessage)
			if (toolCalls >= limits.maxToolCalls) {
				toolLimitExceeded = true
				throw new Error(toolLimitMessage)
			}
			toolCalls += 1
			try {
				const value = await execute(args)
				if (callOutput) collector.append(`${name}: ok`)
				return value
			} catch (error) {
				if (error instanceof ToolCallError) throw error
				throw new ToolCallError(name, errorMessage(error), { cause: error })
			}
		}
	}

	const inspect = (...values: unknown[]): void => {
		collector.append(values.map(formatValue).join(' '))
	}

	try {
		const root = buildBindingRoot(wrapped)
		const names = Object.keys(root).sort()
		if (withArgs && names.includes('args')) {
			return failure('sandbox-unavailable', 'Binding namespace "args" conflicts with run args')
		}
		const raw = await createProgram(program, names, withArgs)(
			...names.map((name) => root[name]),
			inspect,
			createConsole(collector),
			ToolCallError,
			...(withArgs ? [args] : [])
		)
		if (toolLimitExceeded) {
			return failure('tool-limit', toolLimitMessage, collector.output, collector.truncated)
		}
		if (collector.truncated) {
			return failure(
				'output-limit',
				`Output exceeded ${limits.maxOutputBytes} bytes`,
				collector.output,
				true
			)
		}
		const value = serializeValue(raw, limits.maxValueBytes)
		return {
			...(value === undefined ? {} : { value }),
			output: collector.output,
		}
	} catch (error) {
		if (toolLimitExceeded) {
			return failure('tool-limit', toolLimitMessage, collector.output, collector.truncated)
		}
		if (collector.truncated) {
			return failure(
				'output-limit',
				`Output exceeded ${limits.maxOutputBytes} bytes`,
				collector.output,
				true
			)
		}
		const normalized = normalizeError(error)
		return failure(normalized.kind, normalized.message, collector.output)
	}
}
