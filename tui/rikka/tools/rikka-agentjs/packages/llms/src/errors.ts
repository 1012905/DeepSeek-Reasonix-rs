/**
 * 传输层错误分类：HTTP 状态、流内错误与本地配置失败统一为 LLMError
 */

export const LLMErrorCode = {
	NETWORK_ERROR: 'NETWORK_ERROR',
	RATE_LIMIT: 'RATE_LIMIT',
	SERVER_ERROR: 'SERVER_ERROR',
	AUTH_ERROR: 'AUTH_ERROR',
	CONTEXT_LENGTH: 'CONTEXT_LENGTH',
	CONTENT_FILTER: 'CONTENT_FILTER',
	INVALID_RESPONSE: 'INVALID_RESPONSE',
	STREAM_ERROR: 'STREAM_ERROR',
	CONFIG_ERROR: 'CONFIG_ERROR',
	ABORTED: 'ABORTED',
} as const

export type LLMErrorCode = (typeof LLMErrorCode)[keyof typeof LLMErrorCode]

const RETRYABLE_CODES: ReadonlySet<LLMErrorCode> = new Set([
	LLMErrorCode.NETWORK_ERROR,
	LLMErrorCode.RATE_LIMIT,
	LLMErrorCode.SERVER_ERROR,
	LLMErrorCode.STREAM_ERROR,
])

export interface LLMErrorOptions {
	status?: number
	retryAfterMs?: number
	rawResponse?: unknown
	cause?: unknown
}

export class LLMError extends Error {
	readonly code: LLMErrorCode
	readonly retryable: boolean
	readonly status: number | undefined
	readonly retryAfterMs: number | undefined
	readonly rawResponse: unknown

	constructor(code: LLMErrorCode, message: string, options: LLMErrorOptions = {}) {
		super(message, options.cause === undefined ? undefined : { cause: options.cause })
		this.name = 'LLMError'
		this.code = code
		this.retryable = RETRYABLE_CODES.has(code)
		this.status = options.status
		this.retryAfterMs = options.retryAfterMs
		this.rawResponse = options.rawResponse
	}
}

/** 从错误响应体中提取可读文本，兼容字符串与 error 对象 */
export function errorDetail(raw: unknown): string {
	if (typeof raw === 'string') return raw
	if (!raw || typeof raw !== 'object') return ''
	const record = raw as Record<string, any>
	const error = record.error
	if (typeof error === 'string') return error
	if (error && typeof error === 'object') {
		return [error.message, error.type, error.code]
			.filter((value): value is string => typeof value === 'string' && value !== '')
			.join(' ')
	}
	if (typeof record.message === 'string') return record.message
	return ''
}

const CONTEXT_LENGTH_PATTERN =
	/context[\s_-]?(length|window)|maximum context|too many tokens|(prompt|input|messages?) (is|are) too long|reduce the length/i

const CONTENT_FILTER_PATTERN = /content[\s_-]?(filter|policy)|safety (system|policy)|flagged as unsafe/i

export function isContextLengthDetail(detail: string): boolean {
	return CONTEXT_LENGTH_PATTERN.test(detail)
}

export function isContentFilterDetail(detail: string): boolean {
	return CONTENT_FILTER_PATTERN.test(detail)
}

/** 读取 Retry-After，兼容秒数与 HTTP 日期 */
export function parseRetryAfter(headers: Headers | undefined): number | undefined {
	const value = headers?.get('retry-after')
	if (!value) return undefined
	const seconds = Number(value)
	if (Number.isFinite(seconds)) return Math.max(0, seconds * 1000)
	const date = Date.parse(value)
	if (!Number.isNaN(date)) return Math.max(0, date - Date.now())
	return undefined
}

/** 将 HTTP 失败映射为稳定错误码，非上下文类 4xx 归为 CONFIG_ERROR */
export function httpError(
	status: number,
	statusText: string,
	detail: string,
	rawResponse: unknown,
	retryAfterMs?: number
): LLMError {
	const message = detail
		? `HTTP ${status}: ${detail}`
		: `HTTP ${status}: ${statusText || 'request failed'}`
	const options: LLMErrorOptions = { status, rawResponse, retryAfterMs }

	if (status === 401 || status === 403) return new LLMError(LLMErrorCode.AUTH_ERROR, message, options)
	if (status === 429) return new LLMError(LLMErrorCode.RATE_LIMIT, message, options)
	if (status === 408) return new LLMError(LLMErrorCode.NETWORK_ERROR, message, options)
	if (status >= 500) return new LLMError(LLMErrorCode.SERVER_ERROR, message, options)
	if (isContextLengthDetail(detail)) return new LLMError(LLMErrorCode.CONTEXT_LENGTH, message, options)
	if (isContentFilterDetail(detail)) return new LLMError(LLMErrorCode.CONTENT_FILTER, message, options)
	return new LLMError(LLMErrorCode.CONFIG_ERROR, message, options)
}

/** 映射 SSE 流内 error 事件，未知类型按服务端错误处理 */
export function streamError(raw: unknown): LLMError {
	const detail = errorDetail(raw)
	const message = detail || 'Stream reported an error'
	const rawResponse = raw
	const options: LLMErrorOptions = { rawResponse }

	if (/rate.?limit|too many requests/i.test(detail)) {
		return new LLMError(LLMErrorCode.RATE_LIMIT, message, options)
	}
	if (/\b(auth(?:entication)?|unauthorized|forbidden)\b|invalid[ _]api[ _]key/i.test(detail)) {
		return new LLMError(LLMErrorCode.AUTH_ERROR, message, options)
	}
	if (isContextLengthDetail(detail)) {
		return new LLMError(LLMErrorCode.CONTEXT_LENGTH, message, options)
	}
	if (isContentFilterDetail(detail)) {
		return new LLMError(LLMErrorCode.CONTENT_FILTER, message, options)
	}
	return new LLMError(LLMErrorCode.SERVER_ERROR, message, options)
}

export function abortError(): Error {
	const error = new Error('Request aborted')
	error.name = 'AbortError'
	return error
}

export function isAbortError(error: unknown): boolean {
	return error instanceof Error && error.name === 'AbortError'
}

export function errorMessage(error: unknown): string {
	if (error instanceof Error) return error.message || error.name
	return String(error)
}
