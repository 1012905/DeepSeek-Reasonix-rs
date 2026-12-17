/**
 * Worker 协议：host 与 worker 的消息联合类型与运行时校验
 */
import type { CodeRunErrorKind, JsonValue } from './types'

export interface WorkerRunLimits {
	maxToolCalls: number
	maxOutputBytes: number
	maxValueBytes: number
}

export type HostToWorkerMessage =
	| {
			type: 'run'
			code: string
			bindings: string[]
			limits: WorkerRunLimits
			args?: JsonValue
	  }
	| { type: 'tool-result'; id: number; value: JsonValue }
	| { type: 'tool-error'; id: number; message: string }

export type WorkerToHostMessage =
	| { type: 'tool'; id: number; name: string; args?: JsonValue }
	| { type: 'log'; text: string }
	| { type: 'done'; value?: JsonValue }
	| { type: 'error'; kind: CodeRunErrorKind; message: string }

const ERROR_KINDS = {
	exception: true,
	timeout: true,
	abort: true,
	'worker-exit': true,
	'invalid-output': true,
	'output-limit': true,
	'tool-limit': true,
	protocol: true,
	'sandbox-unavailable': true,
} satisfies Record<CodeRunErrorKind, true>

function isRecord(value: unknown): value is Record<string, unknown> {
	return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function isErrorKind(value: unknown): value is CodeRunErrorKind {
	return typeof value === 'string' && Object.hasOwn(ERROR_KINDS, value)
}

/** 结构校验 JSON 值；只想避免重序列化，不复制数据 */
function isJsonValue(
	value: unknown,
	path: WeakSet<object> = new WeakSet<object>()
): value is JsonValue {
	if (value === null || typeof value === 'string' || typeof value === 'boolean') return true
	if (typeof value === 'number') return Number.isFinite(value)
	if (typeof value !== 'object') return false
	if (path.has(value)) return false
	path.add(value)
	const ok = Array.isArray(value)
		? value.every((item) => isJsonValue(item, path))
		: Object.values(value as Record<string, unknown>).every((item) => isJsonValue(item, path))
	path.delete(value)
	return ok
}

function isIdentifier(value: unknown): value is number {
	return typeof value === 'number' && Number.isInteger(value) && value >= 0
}

function isLimit(value: unknown): value is number {
	return typeof value === 'number' && Number.isFinite(value) && value > 0
}

function isRunLimits(value: unknown): value is WorkerRunLimits {
	if (!isRecord(value)) return false
	return (
		isLimit(value.maxToolCalls) && isLimit(value.maxOutputBytes) && isLimit(value.maxValueBytes)
	)
}

type JsonOutcome = { ok: true; value: JsonValue } | { ok: false }

/** 只接受可 JSON 往返的值，顺带消除 undefined 字段、函数与循环引用 */
function normalizeJson(value: unknown): JsonOutcome {
	let serialized: string | undefined
	try {
		serialized = JSON.stringify(value)
	} catch {
		return { ok: false }
	}
	if (serialized === undefined) return { ok: false }
	return { ok: true, value: JSON.parse(serialized) as JsonValue }
}

export function parseHostToWorkerMessage(data: unknown): HostToWorkerMessage | null {
	if (!isRecord(data)) return null
	switch (data.type) {
		case 'run': {
			const bindings = data.bindings
			if (
				typeof data.code !== 'string' ||
				!Array.isArray(bindings) ||
				!bindings.every((name) => typeof name === 'string') ||
				!isRunLimits(data.limits) ||
				(data.args !== undefined && !isJsonValue(data.args))
			) {
				return null
			}
			return {
				type: 'run',
				code: data.code,
				bindings: bindings,
				limits: {
					maxToolCalls: data.limits.maxToolCalls,
					maxOutputBytes: data.limits.maxOutputBytes,
					maxValueBytes: data.limits.maxValueBytes,
				},
				...(data.args === undefined ? {} : { args: data.args }),
			}
		}
		case 'tool-result': {
			if (!isIdentifier(data.id) || !isJsonValue(data.value)) return null
			return { type: 'tool-result', id: data.id, value: data.value }
		}
		case 'tool-error':
			if (!isIdentifier(data.id) || typeof data.message !== 'string') return null
			return { type: 'tool-error', id: data.id, message: data.message }
		default:
			return null
	}
}

export function parseWorkerToHostMessage(data: unknown): WorkerToHostMessage | null {
	if (!isRecord(data)) return null
	switch (data.type) {
		case 'tool': {
			if (!isIdentifier(data.id) || typeof data.name !== 'string' || data.name === '') {
				return null
			}
			if (data.args === undefined) return { type: 'tool', id: data.id, name: data.name }
			const args = normalizeJson(data.args)
			if (!args.ok) return null
			return { type: 'tool', id: data.id, name: data.name, args: args.value }
		}
		case 'log':
			if (typeof data.text !== 'string') return null
			return { type: 'log', text: data.text }
		case 'done': {
			if (data.value === undefined) return { type: 'done' }
			const value = normalizeJson(data.value)
			if (!value.ok) return null
			return { type: 'done', value: value.value }
		}
		case 'error':
			if (!isErrorKind(data.kind) || typeof data.message !== 'string') return null
			return { type: 'error', kind: data.kind, message: data.message }
		default:
			return null
	}
}
