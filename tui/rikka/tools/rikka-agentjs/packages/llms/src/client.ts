/**
 * 请求构造、非流式响应解析与请求守卫
 */
import {
	LLMError,
	LLMErrorCode,
	abortError,
	errorDetail,
	errorMessage,
	httpError,
	isAbortError,
	parseRetryAfter,
} from './errors'
import type {
	AssistantMessage,
	ChatRequest,
	ChatResponse,
	FinishReason,
	Message,
	MessageContent,
	ResolvedLLMConfig,
	ToolCall,
	ToolChoice,
	ToolSchema,
	Usage,
} from './types'
import { modelPatch } from './utils'

export const EMPTY_USAGE: Usage = { promptTokens: 0, completionTokens: 0, totalTokens: 0 }

/** 单次请求的中止与模型静默超时 */
export interface RequestGuard {
	readonly signal: AbortSignal
	readonly idleTimedOut: boolean
	/** 收到模型活动时重置静默计时 */
	touch(): void
	cleanup(): void
}

export function createRequestGuard(
	externalSignal: AbortSignal | undefined,
	idleTimeoutMs: number
): RequestGuard {
	const controller = new AbortController()
	let idleTimedOut = false
	let idleTimer: ReturnType<typeof setTimeout> | undefined

	const abortFromExternal = () => controller.abort()
	if (externalSignal) {
		if (externalSignal.aborted) controller.abort()
		else externalSignal.addEventListener('abort', abortFromExternal, { once: true })
	}

	const armIdleTimer = () => {
		if (idleTimer !== undefined) clearTimeout(idleTimer)
		idleTimer = setTimeout(() => {
			idleTimedOut = true
			controller.abort()
		}, idleTimeoutMs)
	}
	armIdleTimer()

	return {
		signal: controller.signal,
		get idleTimedOut() {
			return idleTimedOut
		},
		touch() {
			if (controller.signal.aborted) return
			armIdleTimer()
		},
		cleanup() {
			if (idleTimer !== undefined) clearTimeout(idleTimer)
			externalSignal?.removeEventListener('abort', abortFromExternal)
		},
	}
}

function serializeContent(content: MessageContent): unknown {
	if (typeof content === 'string') return content
	return content.map((part) => {
		switch (part.type) {
			case 'text':
				return { type: 'text', text: part.text }
			case 'image':
				return {
					type: 'image_url',
					image_url: {
						url: part.url,
						...(part.detail ? { detail: part.detail } : {}),
					},
				}
			case 'file':
				throw new LLMError(
					LLMErrorCode.CONFIG_ERROR,
					'File content parts are not supported by the OpenAI-compatible transport'
				)
		}
	})
}

function serializeMessage(message: Message, replayReasoning: boolean): Record<string, unknown> {
	switch (message.role) {
		case 'system':
			return { role: 'system', content: message.content }
		case 'user':
			return { role: 'user', content: serializeContent(message.content) }
		case 'assistant': {
			const wire: Record<string, unknown> = { role: 'assistant', content: message.content }
			if (message.toolCalls && message.toolCalls.length > 0) {
				wire.tool_calls = message.toolCalls.map((call) => ({
					id: call.id,
					type: 'function',
					function: { name: call.name, arguments: call.arguments },
				}))
			}
			if (replayReasoning && message.reasoning) {
				wire.reasoning_content = message.reasoning
			}
			return wire
		}
		case 'tool':
			return { role: 'tool', tool_call_id: message.toolCallId, content: message.content }
	}
}

function toWireTool(tool: ToolSchema): Record<string, unknown> {
	return {
		type: 'function',
		function: { name: tool.name, description: tool.description, parameters: tool.parameters },
	}
}

function toWireToolChoice(choice: ToolChoice, config: ResolvedLLMConfig): unknown {
	if (typeof choice === 'string') return choice
	if (config.capabilities && !config.capabilities.namedToolChoice) return 'required'
	return { type: 'function', function: { name: choice.name } }
}

function hasImagePart(content: MessageContent): boolean {
	return typeof content !== 'string' && content.some((part) => part.type === 'image')
}

/** 构造最终请求体，顺序固定为：基础字段 → 思考档位 → 模型补丁 → 宿主变换 */
export function buildRequest(
	config: ResolvedLLMConfig,
	request: ChatRequest,
	stream: boolean
): Record<string, unknown> {
	if (config.capabilities && !config.capabilities.vision) {
		const containsImage = request.messages.some(
			(message) => message.role === 'user' && hasImagePart(message.content)
		)
		if (containsImage) {
			throw new LLMError(
				LLMErrorCode.CONFIG_ERROR,
				'Model capabilities.vision is false but the request contains image parts'
			)
		}
	}

	const replayReasoning = config.capabilities?.replayReasoning === true
	const body: Record<string, unknown> = {
		model: config.model,
		messages: request.messages.map((message) => serializeMessage(message, replayReasoning)),
	}

	if (request.tools && request.tools.length > 0) {
		body.tools = request.tools.map(toWireTool)
		if (request.toolChoice !== undefined) {
			body.tool_choice = toWireToolChoice(request.toolChoice, config)
		}
	}

	const generation = request.generation
	if (generation) {
		if (generation.temperature !== undefined) body.temperature = generation.temperature
		if (generation.maxTokens !== undefined) body.max_tokens = generation.maxTokens
		if (generation.topP !== undefined) body.top_p = generation.topP
	}

	if (stream) {
		body.stream = true
		// 统一请求用量，流式最终 chunk 才会带回 usage；不支持的端点可用 transformRequestBody 删除
		body.stream_options = { include_usage: true }
	}

	if (config.reasoning) body.reasoning_effort = config.reasoning
	modelPatch(body, config.baseURL)

	if (config.transformRequestBody) {
		try {
			const transformed = config.transformRequestBody(body)
			if (transformed !== undefined) return transformed
		} catch (error) {
			throw new LLMError(
				LLMErrorCode.CONFIG_ERROR,
				`transformRequestBody failed: ${errorMessage(error)}`,
				{ cause: error }
			)
		}
	}

	return body
}

function buildHeaders(config: ResolvedLLMConfig, stream: boolean): Record<string, string> {
	const headers: Record<string, string> = {
		'Content-Type': 'application/json',
		...(stream ? { Accept: 'text/event-stream' } : {}),
		...(config.apiKey ? { Authorization: `Bearer ${config.apiKey}` } : {}),
		...config.headers,
	}
	return headers
}

async function readErrorResponse(response: Response): Promise<{ detail: string; raw: unknown }> {
	let text = ''
	try {
		text = await response.text()
	} catch (error) {
		if (isAbortError(error)) throw error
	}
	if (!text) return { detail: '', raw: undefined }
	try {
		const raw: unknown = JSON.parse(text)
		return { detail: errorDetail(raw), raw }
	} catch {
		return { detail: text.slice(0, 500), raw: text }
	}
}

export async function performFetch(
	config: ResolvedLLMConfig,
	body: Record<string, unknown>,
	signal: AbortSignal,
	stream: boolean
): Promise<Response> {
	if (signal.aborted) throw abortError()

	let response: Response
	try {
		response = await config.fetch(`${config.baseURL}/chat/completions`, {
			method: 'POST',
			headers: buildHeaders(config, stream),
			body: JSON.stringify(body),
			signal,
		})
	} catch (error) {
		if (isAbortError(error)) throw error
		throw new LLMError(
			LLMErrorCode.NETWORK_ERROR,
			`Network request failed: ${errorMessage(error)}`,
			{ cause: error }
		)
	}

	if (!response.ok) {
		const { detail, raw } = await readErrorResponse(response)
		throw httpError(
			response.status,
			response.statusText,
			detail,
			raw,
			parseRetryAfter(response.headers)
		)
	}

	return response
}

async function readJson(response: Response): Promise<unknown> {
	try {
		return await response.json()
	} catch (error) {
		if (isAbortError(error)) throw error
		throw new LLMError(LLMErrorCode.INVALID_RESPONSE, 'Response body is not valid JSON', {
			cause: error,
		})
	}
}

function numberOrZero(value: unknown): number {
	return typeof value === 'number' && Number.isFinite(value) ? value : 0
}

export function parseUsage(raw: unknown): Usage | undefined {
	if (!raw || typeof raw !== 'object') return undefined
	const usage = raw as Record<string, any>
	const promptTokens = numberOrZero(usage.prompt_tokens)
	const completionTokens = numberOrZero(usage.completion_tokens)
	const totalTokens = numberOrZero(usage.total_tokens) || promptTokens + completionTokens
	const cachedTokens = usage.prompt_tokens_details?.cached_tokens ?? usage.prompt_cache_hit_tokens
	const reasoningTokens = usage.completion_tokens_details?.reasoning_tokens
	return {
		promptTokens,
		completionTokens,
		totalTokens,
		...(typeof cachedTokens === 'number' ? { cachedTokens } : {}),
		...(typeof reasoningTokens === 'number' ? { reasoningTokens } : {}),
	}
}

export function toFinishReason(raw: unknown): FinishReason {
	switch (raw) {
		case 'tool_calls':
		case 'function_call': // Gemini 用该值表示工具调用
			return 'tool_calls'
		case 'length':
		case 'max_tokens':
			return 'length'
		case 'content_filter':
			return 'content_filter'
		default:
			return 'stop'
	}
}

/**
 * finish_reason 只作提示，最终以解析出的工具调用为准
 *
 * 兼容两类偏差：声明 `tool_calls` 却没有载荷，以及带工具调用却声明 `stop`
 */
export function alignFinishReason(reason: FinishReason, toolCallCount: number): FinishReason {
	if (toolCallCount === 0) return reason === 'tool_calls' ? 'stop' : reason
	return reason === 'stop' ? 'tool_calls' : reason
}

let fallbackToolCallSequence = 0

export function nextFallbackToolCallId(): string {
	fallbackToolCallSequence += 1
	return `call_${Date.now().toString(36)}_${fallbackToolCallSequence}`
}

function readToolCalls(raw: unknown): ToolCall[] {
	if (!Array.isArray(raw)) return []
	const calls: ToolCall[] = []
	for (const entry of raw) {
		if (!entry || typeof entry !== 'object') continue
		const record = entry as Record<string, any>
		const fn = record.function && typeof record.function === 'object' ? record.function : {}
		calls.push({
			id:
				typeof record.id === 'string' && record.id !== ''
					? record.id
					: nextFallbackToolCallId(),
			name: typeof fn.name === 'string' ? fn.name : '',
			arguments: typeof fn.arguments === 'string' ? fn.arguments : '',
		})
	}
	return calls
}

function readReasoning(message: Record<string, any>): string | undefined {
	if (typeof message.reasoning_content === 'string' && message.reasoning_content !== '') {
		return message.reasoning_content
	}
	if (typeof message.reasoning === 'string' && message.reasoning !== '') {
		return message.reasoning
	}
	return undefined
}

export function parseChatResponse(
	data: unknown,
	rawRequest: unknown,
	rawResponse: unknown
): ChatResponse {
	const root = data && typeof data === 'object' ? (data as Record<string, any>) : {}
	const choice = Array.isArray(root.choices) ? root.choices[0] : undefined
	if (!choice || typeof choice !== 'object') {
		throw new LLMError(LLMErrorCode.INVALID_RESPONSE, 'Response has no choices', {
			rawResponse,
		})
	}

	const wireMessage =
		choice.message && typeof choice.message === 'object' ? choice.message : {}
	const content = typeof wireMessage.content === 'string' ? wireMessage.content : null
	const reasoning = readReasoning(wireMessage)
	const toolCalls = readToolCalls(wireMessage.tool_calls)
	const finishReason = alignFinishReason(toFinishReason(choice.finish_reason), toolCalls.length)

	const message: AssistantMessage = { role: 'assistant', content }
	// 截断响应里的 tool_calls 参数不完整，不交给 Agent 执行
	if (toolCalls.length > 0 && finishReason !== 'length') message.toolCalls = toolCalls
	if (reasoning !== undefined) message.reasoning = reasoning

	return {
		message,
		finishReason,
		usage: parseUsage(root.usage) ?? EMPTY_USAGE,
		rawRequest,
		rawResponse,
	}
}

export async function requestChat(
	config: ResolvedLLMConfig,
	request: ChatRequest,
	guard: RequestGuard
): Promise<ChatResponse> {
	const body = buildRequest(config, request, false)
	const response = await performFetch(config, body, guard.signal, false)
	const data = await readJson(response)

	let parsed = data
	if (config.transformResponse) {
		try {
			parsed = config.transformResponse(data)
		} catch (error) {
			throw new LLMError(
				LLMErrorCode.CONFIG_ERROR,
				`transformResponse failed: ${errorMessage(error)}`,
				{ cause: error }
			)
		}
	}

	return parseChatResponse(parsed, body, data)
}
