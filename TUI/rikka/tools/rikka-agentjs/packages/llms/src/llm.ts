/**
 * LLM 门面：配置解析、重试与静默超时
 */
import { type RequestGuard, createRequestGuard, requestChat } from './client'
import { LLMError, LLMErrorCode, errorMessage, isAbortError } from './errors'
import { requestStream } from './stream'
import type {
	ChatRequest,
	ChatResponse,
	LLMConfig,
	ModelCapabilities,
	ResolvedLLMConfig,
	StreamRequest,
} from './types'
import { normalizeBaseURL } from './utils'

const DEFAULT_IDLE_TIMEOUT_MS = 300_000
const DEFAULT_MAX_RETRIES = 2
const DEFAULT_BASE_DELAY_MS = 500
const DEFAULT_MAX_DELAY_MS = 8_000
const RETRY_JITTER_RATIO = 0.2

export interface RetryInfo {
	/** 第几次重试，从 1 开始 */
	attempt: number
	/** 最大重试次数 */
	maxAttempts: number
	delayMs: number
	error: LLMError
}

function configError(message: string): LLMError {
	return new LLMError(LLMErrorCode.CONFIG_ERROR, message)
}

function assertPositive(name: string, value: number): void {
	if (!Number.isFinite(value) || value <= 0) {
		throw configError(`LLM config "${name}" must be a positive finite number`)
	}
}

function resolveCapabilities(capabilities: ModelCapabilities | undefined): ModelCapabilities | undefined {
	if (!capabilities) return undefined
	if (!Number.isFinite(capabilities.contextWindow) || capabilities.contextWindow <= 0) {
		throw configError('LLM config "capabilities.contextWindow" must be a positive number')
	}
	return { ...capabilities }
}

/** 校验并补全默认配置，构造期的失败统一为 CONFIG_ERROR */
export function resolveLLMConfig(config: LLMConfig): ResolvedLLMConfig {
	const model = config.model?.trim()
	if (!model) throw configError('LLM config requires a non-empty model')

	const idleTimeoutMs = config.idleTimeoutMs ?? DEFAULT_IDLE_TIMEOUT_MS
	assertPositive('idleTimeoutMs', idleTimeoutMs)

	const maxRetries = config.retry?.maxRetries ?? DEFAULT_MAX_RETRIES
	if (!Number.isInteger(maxRetries) || maxRetries < 0) {
		throw configError('LLM config "retry.maxRetries" must be a non-negative integer')
	}
	const baseDelayMs = config.retry?.baseDelayMs ?? DEFAULT_BASE_DELAY_MS
	const maxDelayMs = config.retry?.maxDelayMs ?? DEFAULT_MAX_DELAY_MS
	assertPositive('retry.baseDelayMs', baseDelayMs)
	assertPositive('retry.maxDelayMs', maxDelayMs)
	if (baseDelayMs > maxDelayMs) {
		throw configError('LLM config "retry.baseDelayMs" must not exceed "retry.maxDelayMs"')
	}

	return {
		baseURL: normalizeBaseURL(config.baseURL),
		model,
		apiKey: config.apiKey ?? '',
		headers: { ...config.headers },
		fetch: config.customFetch ?? globalThis.fetch.bind(globalThis),
		transformRequestBody: config.transformRequestBody,
		transformResponse: config.transformResponse,
		idleTimeoutMs,
		retry: {
			maxRetries,
			baseDelayMs,
			maxDelayMs,
			respectRetryAfter: config.retry?.respectRetryAfter ?? true,
		},
		capabilities: resolveCapabilities(config.capabilities),
		reasoning: config.reasoning,
	}
}

function mapAttemptError(
	error: unknown,
	guard: RequestGuard,
	externalSignal: AbortSignal | undefined,
	config: ResolvedLLMConfig
): LLMError {
	if (error instanceof LLMError) return error
	if (guard.idleTimedOut) {
		return new LLMError(
			LLMErrorCode.NETWORK_ERROR,
			`Model idle timeout after ${config.idleTimeoutMs} ms`,
			{ cause: error }
		)
	}
	if (externalSignal?.aborted || isAbortError(error)) {
		return new LLMError(LLMErrorCode.ABORTED, 'Request aborted', { cause: error })
	}
	return new LLMError(
		LLMErrorCode.NETWORK_ERROR,
		`Network request failed: ${errorMessage(error)}`,
		{ cause: error }
	)
}

export class LLM {
	private current: ResolvedLLMConfig
	private readonly retryListeners = new Set<(info: RetryInfo) => void>()

	constructor(config: LLMConfig) {
		this.current = resolveLLMConfig(config)
	}

	get config(): ResolvedLLMConfig {
		return this.current
	}

	/** 非流式请求，返回完整响应 */
	chat(request: ChatRequest): Promise<ChatResponse> {
		return this.execute(request, false)
	}

	/** 流式请求，增量通过 `onEvent` 派发，返回组装后的完整响应 */
	stream(request: StreamRequest): Promise<ChatResponse> {
		return this.execute(request, true)
	}

	/** 热更新思考档位，影响后续请求；`''` 或 undefined 不下发 */
	setReasoning(reasoning?: string): void {
		this.current.reasoning = reasoning
	}

	/**
	 * 原地更新配置，未提供的字段保留当前值
	 *
	 * 用于换模型、能力位或密钥，保留 customFetch、headers、重试与超时设置
	 */
	reconfigure(patch: Partial<LLMConfig>): void {
		const current = this.current
		const defined = Object.fromEntries(
			Object.entries(patch).filter(([, value]) => value !== undefined)
		) as Partial<LLMConfig>
		const { retry: retryPatch, ...rest } = defined
		this.current = resolveLLMConfig({
			baseURL: current.baseURL,
			model: current.model,
			apiKey: current.apiKey,
			headers: { ...current.headers },
			customFetch: current.fetch,
			transformRequestBody: current.transformRequestBody,
			transformResponse: current.transformResponse,
			idleTimeoutMs: current.idleTimeoutMs,
			retry: { ...current.retry, ...(retryPatch ?? {}) },
			capabilities: current.capabilities,
			reasoning: current.reasoning,
			...rest,
		})
	}

	/** 订阅重试事件，返回取消订阅函数 */
	onRetry(listener: (info: RetryInfo) => void): () => void {
		this.retryListeners.add(listener)
		return () => {
			this.retryListeners.delete(listener)
		}
	}

	private notifyRetry(info: RetryInfo): void {
		for (const listener of this.retryListeners) {
			try {
				listener(info)
			} catch {
				// 宿主回调异常不影响重试
			}
		}
	}

	private retryDelay(retryNumber: number, error: LLMError): number {
		const { baseDelayMs, maxDelayMs, respectRetryAfter } = this.config.retry
		if (respectRetryAfter && error.retryAfterMs !== undefined) {
			return Math.min(error.retryAfterMs, maxDelayMs)
		}
		const exponential = Math.min(baseDelayMs * 2 ** (retryNumber - 1), maxDelayMs)
		const jitter = exponential * RETRY_JITTER_RATIO * (Math.random() * 2 - 1)
		return Math.max(0, Math.min(maxDelayMs, Math.round(exponential + jitter)))
	}

	private sleep(ms: number, signal: AbortSignal | undefined): Promise<void> {
		if (signal?.aborted) {
			return Promise.reject(new LLMError(LLMErrorCode.ABORTED, 'Request aborted'))
		}
		return new Promise((resolve, reject) => {
			const onAbort = () => {
				clearTimeout(timer)
				signal?.removeEventListener('abort', onAbort)
				reject(new LLMError(LLMErrorCode.ABORTED, 'Request aborted'))
			}
			const timer = setTimeout(() => {
				signal?.removeEventListener('abort', onAbort)
				resolve()
			}, ms)
			signal?.addEventListener('abort', onAbort, { once: true })
		})
	}

	private async execute(
		request: ChatRequest | StreamRequest,
		stream: boolean
	): Promise<ChatResponse> {
		const { maxRetries } = this.config.retry

		for (let attempt = 0; ; attempt++) {
			let emitted = false
			const streamRequest: StreamRequest | undefined = stream
				? {
						...(request as StreamRequest),
						onEvent: (event) => {
							// 已有可见输出后不再重试，避免重复内容
							if (event.type !== 'usage') emitted = true
							try {
								;(request as StreamRequest).onEvent?.(event)
							} catch {
								// 宿主回调异常不应中断传输，也不该伪装成网络错误
							}
						},
					}
				: undefined

			const guard = createRequestGuard(request.signal, this.config.idleTimeoutMs)

			try {
				const response = stream
					? await requestStream(this.config, streamRequest!, guard)
					: await requestChat(this.config, request, guard)
				guard.cleanup()
				return response
			} catch (error) {
				guard.cleanup()
				const mapped = mapAttemptError(error, guard, request.signal, this.config)
				// 静默超时说明服务端已长时间无输出，自动重试只会把等待再拉长一轮
				if (!mapped.retryable || emitted || guard.idleTimedOut || attempt >= maxRetries) {
					throw mapped
				}

				const delayMs = this.retryDelay(attempt + 1, mapped)
				this.notifyRetry({
					attempt: attempt + 1,
					maxAttempts: maxRetries,
					delayMs,
					error: mapped,
				})
				await this.sleep(delayMs, request.signal)
			}
		}
	}
}
