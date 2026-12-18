/**
 * SSE 解析、流式增量派发与完整响应组装
 */
import {
	EMPTY_USAGE,
	type RequestGuard,
	alignFinishReason,
	buildRequest,
	nextFallbackToolCallId,
	parseUsage,
	performFetch,
	toFinishReason,
} from './client'
import { LLMError, LLMErrorCode, abortError, isAbortError, streamError } from './errors'
import type {
	ChatResponse,
	FinishReason,
	ResolvedLLMConfig,
	StreamEvent,
	StreamRequest,
	ToolCall,
	Usage,
} from './types'

interface PartialToolCall {
	id?: string
	name?: string
	arguments: string
}

/** 取出一帧 SSE，帧之间以空行分隔 */
function takeFrame(buffer: string): { frame: string; rest: string } | undefined {
	const match = /\r?\n\r?\n/.exec(buffer)
	if (!match) return undefined
	return {
		frame: buffer.slice(0, match.index),
		rest: buffer.slice(match.index + match[0].length),
	}
}

function readFrameData(frame: string): string | undefined {
	const dataLines: string[] = []
	for (const line of frame.split(/\r?\n/)) {
		if (!line.startsWith('data:')) continue
		const value = line.slice(5)
		dataLines.push(value.startsWith(' ') ? value.slice(1) : value)
	}
	return dataLines.length > 0 ? dataLines.join('\n') : undefined
}

function readChunk(
	reader: ReadableStreamDefaultReader<Uint8Array>,
	signal: AbortSignal
): Promise<ReadableStreamReadResult<Uint8Array>> {
	if (signal.aborted) return Promise.reject(abortError())
	return new Promise((resolve, reject) => {
		const onAbort = () => {
			signal.removeEventListener('abort', onAbort)
			void reader.cancel().catch(() => {})
			reject(abortError())
		}
		signal.addEventListener('abort', onAbort, { once: true })
		reader.read().then(
			(result) => {
				signal.removeEventListener('abort', onAbort)
				resolve(result)
			},
			(error: unknown) => {
				signal.removeEventListener('abort', onAbort)
				reject(error instanceof Error ? error : new Error('Response stream read failed'))
			}
		)
	})
}

function readText(value: unknown): string | undefined {
	return typeof value === 'string' && value !== '' ? value : undefined
}

function assembleToolCalls(calls: Map<number, PartialToolCall>): ToolCall[] {
	return [...calls.entries()]
		.sort(([left], [right]) => left - right)
		.map(([, call]) => ({
			id: call.id ?? nextFallbackToolCallId(),
			name: call.name ?? '',
			arguments: call.arguments,
		}))
}

export async function requestStream(
	config: ResolvedLLMConfig,
	request: StreamRequest,
	guard: RequestGuard
): Promise<ChatResponse> {
	const body = buildRequest(config, request, true)
	const response = await performFetch(config, body, guard.signal, true)

	if (!response.body) {
		throw new LLMError(LLMErrorCode.INVALID_RESPONSE, 'Streaming response has no body')
	}

	const reader = response.body.getReader()
	const decoder = new TextDecoder()
	const captureRaw = request.captureRaw === true
	const calls = new Map<number, PartialToolCall>()
	let rawText = ''
	let buffer = ''
	let text = ''
	let reasoning = ''
	let finishReason: FinishReason | undefined
	let observedUsage: Usage | undefined
	let finishEmitted = false
	let sawDone = false

	const emit = (event: StreamEvent) => request.onEvent?.(event)

	const handleFrame = (frame: string): boolean => {
		const data = readFrameData(frame)
		if (data === undefined) return false
		if (data.trim() === '[DONE]') return true

		let chunk: any
		try {
			chunk = JSON.parse(data)
		} catch (error) {
			throw new LLMError(LLMErrorCode.STREAM_ERROR, 'Stream chunk is not valid JSON', {
				cause: error,
				rawResponse: data,
			})
		}

		if (!chunk || typeof chunk !== 'object') return false
		if (chunk.error) throw streamError(chunk.error)

		const parsedUsage = parseUsage(chunk.usage)
		if (parsedUsage) {
			observedUsage = parsedUsage
			emit({ type: 'usage', usage: parsedUsage })
		}

		const choice = Array.isArray(chunk.choices) ? chunk.choices[0] : undefined
		if (!choice || typeof choice !== 'object') return false

		const delta = choice.delta && typeof choice.delta === 'object' ? choice.delta : {}

		let active = false
		const reasoningText = readText(delta.reasoning_content) ?? readText(delta.reasoning)
		if (reasoningText !== undefined) {
			reasoning += reasoningText
			emit({ type: 'reasoning-delta', text: reasoningText })
			active = true
		}

		const contentText = readText(delta.content)
		if (contentText !== undefined) {
			text += contentText
			emit({ type: 'text-delta', text: contentText })
			active = true
		}

		if (Array.isArray(delta.tool_calls) && delta.tool_calls.length > 0) {
			active = true
			for (const rawCall of delta.tool_calls) {
				if (!rawCall || typeof rawCall !== 'object') continue
				const index = typeof rawCall.index === 'number' ? rawCall.index : 0
				let call = calls.get(index)
				if (!call) {
					call = { arguments: '' }
					calls.set(index, call)
				}
				if (typeof rawCall.id === 'string' && rawCall.id !== '') call.id = rawCall.id
				const fn =
					rawCall.function && typeof rawCall.function === 'object' ? rawCall.function : {}
				const name = readText(fn.name)
				if (name !== undefined) call.name = name
				const argumentsDelta = typeof fn.arguments === 'string' ? fn.arguments : ''
				call.arguments += argumentsDelta
				emit({
					type: 'tool-call-delta',
					index,
					...(typeof rawCall.id === 'string' ? { id: rawCall.id } : {}),
					...(name !== undefined ? { name } : {}),
					argumentsDelta,
				})
			}
		}

		if (typeof choice.finish_reason === 'string') {
			finishReason = toFinishReason(choice.finish_reason)
			if (!finishEmitted) {
				finishEmitted = true
				emit({ type: 'finish', finishReason: alignFinishReason(finishReason, calls.size) })
			}
			active = true
		}

		if (active) guard.touch()

		return false
	}

	try {
		while (!sawDone) {
			let result: ReadableStreamReadResult<Uint8Array>
			try {
				result = await readChunk(reader, guard.signal)
			} catch (error) {
				if (isAbortError(error)) throw error
				throw new LLMError(
					LLMErrorCode.STREAM_ERROR,
					'Failed to read response stream',
					{ cause: error }
				)
			}
			if (result.done) break
			const decoded = decoder.decode(result.value, { stream: true })
			buffer += decoded
			if (captureRaw) rawText += decoded

			for (;;) {
				const taken = takeFrame(buffer)
				if (!taken) break
				buffer = taken.rest
				if (handleFrame(taken.frame)) {
					sawDone = true
					break
				}
			}
		}

		const tail = decoder.decode()
		buffer += tail
		if (captureRaw) rawText += tail
		if (!sawDone && buffer.trim() !== '') {
			handleFrame(buffer)
		}

		if (guard.signal.aborted) throw abortError()
	} finally {
		await reader.cancel().catch(() => {})
		reader.releaseLock()
	}

	const toolCalls = assembleToolCalls(calls)
	const finalFinishReason = alignFinishReason(finishReason ?? 'stop', toolCalls.length)
	if (!finishEmitted) emit({ type: 'finish', finishReason: finalFinishReason })
	const message: ChatResponse['message'] = {
		role: 'assistant',
		content: text.length > 0 ? text : null,
	}
	// 截断流里的 tool_calls 参数不完整，不交给 Agent 执行
	if (toolCalls.length > 0 && finalFinishReason !== 'length') message.toolCalls = toolCalls
	if (reasoning.length > 0) message.reasoning = reasoning

	return {
		message,
		finishReason: finalFinishReason,
		usage: observedUsage ?? EMPTY_USAGE,
		rawRequest: body,
		...(captureRaw ? { rawResponse: rawText } : {}),
	}
}
