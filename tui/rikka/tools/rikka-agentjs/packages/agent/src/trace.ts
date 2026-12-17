/**
 * 轨迹记录：按 turn / step / tool 三级结构保存可观测数据
 *
 * 不进入 snapshot，单独通道订阅；内部的更新一律替换对象，读到的快照不再变化
 */
import type { GenerationOptions, Message } from '@rikka-agentjs/llms'

import { AgentError } from './errors'
import type {
	AgentErrorInfo,
	AgentTrace,
	ComposedPrompt,
	TraceCompression,
	TraceConfig,
	TraceStep,
	TraceToolCall,
	TraceTurn,
	TurnResult,
	VisualContextInfo,
} from './types'
import { suppress } from './utils'

export const DEFAULT_TRACE_MAX_TURNS = 20
export const DEFAULT_TRACE_MAX_BYTES_PER_STEP = 256 * 1024

export interface ResolvedTraceConfig {
	enabled: boolean
	captureRaw: boolean
	maxTurns: number
	maxBytesPerStep: number
}

export function resolveTraceConfig(config: TraceConfig = {}): ResolvedTraceConfig {
	const maxTurns = config.maxTurns ?? DEFAULT_TRACE_MAX_TURNS
	if (!Number.isInteger(maxTurns) || maxTurns <= 0) {
		throw new AgentError('trace.maxTurns must be a positive integer')
	}
	const maxBytesPerStep = config.maxBytesPerStep ?? DEFAULT_TRACE_MAX_BYTES_PER_STEP
	if (!Number.isInteger(maxBytesPerStep) || maxBytesPerStep <= 0) {
		throw new AgentError('trace.maxBytesPerStep must be a positive integer')
	}
	return {
		enabled: config.enabled ?? true,
		captureRaw: config.captureRaw ?? false,
		maxTurns,
		maxBytesPerStep,
	}
}

/** 把 wire 数据转成可存储的文本；已经是字符串的原样保留 */
export function serializeRaw(value: unknown): string | undefined {
	if (value === undefined || value === null) return undefined
	if (typeof value === 'string') return value
	try {
		return JSON.stringify(value)
	} catch {
		return undefined
	}
}

/** 按字节上限截断，避免多字节字符被切出半个码点；`bytes` 是裁剪后的实际字节数 */
function clip(
	text: string,
	maxBytes: number
): { text: string; truncated: boolean; bytes: number } {
	const encoded = new TextEncoder().encode(text)
	if (encoded.length <= maxBytes) return { text, truncated: false, bytes: encoded.length }
	const clipped = new TextDecoder()
		.decode(encoded.subarray(0, maxBytes))
		.replace(/\uFFFD$/, '')
	return {
		text: clipped,
		truncated: true,
		bytes: new TextEncoder().encode(clipped).length,
	}
}

export interface TraceStepInput {
	turnId: string
	stepId: string
	prompt: ComposedPrompt
	messages: Message[]
	toolCount: number
	generation?: GenerationOptions
	/** 本步注入的视觉上下文摘要 */
	visualContexts?: VisualContextInfo[]
	/** 本步发起请求前的自动压缩结果 */
	compression?: TraceCompression
}

export interface TraceStepResultInput {
	response?: TraceStep['response']
	/** 已序列化的 wire 文本，与 rawResponse 共享 maxBytesPerStep 预算 */
	rawRequest?: string
	rawResponse?: string
}

export interface TraceToolInput {
	turnId: string
	stepId: string
	id: string
	name: string
	args: unknown
	nested: boolean
	parentId?: string
}

export interface TraceToolResultInput {
	turnId: string
	stepId: string
	id: string
	content: string
	isError: boolean
	/** 缺开始记录时用于补全条目 */
	name?: string
	/** 缺省时按记录器里的开始时间计算 */
	durationMs?: number
}

export class TraceRecorder {
	private readonly config: ResolvedTraceConfig
	private turns: TraceTurn[] = []
	private sequence = 0
	private cached: AgentTrace | null = null
	private readonly listeners = new Set<(trace: AgentTrace) => void>()

	constructor(config?: TraceConfig) {
		this.config = resolveTraceConfig(config)
	}

	get enabled(): boolean {
		return this.config.enabled
	}

	/** 关闭 trace 时不抓取原文 */
	get captureRaw(): boolean {
		return this.config.enabled && this.config.captureRaw
	}

	get trace(): AgentTrace {
		if (!this.cached) {
			this.cached = {
				turns: this.turns.map((turn) => ({
					...turn,
					steps: turn.steps.map((step) => ({
						...step,
						request: { ...step.request },
						toolCalls: [...step.toolCalls],
						timing: { ...step.timing },
					})),
				})),
			}
		}
		return this.cached
	}

	subscribe(listener: (trace: AgentTrace) => void): () => void {
		this.listeners.add(listener)
		return () => {
			this.listeners.delete(listener)
		}
	}

	startTurn(turnId: string, userMessageId: string): void {
		if (!this.enabled) return
		this.turns = [
			...this.turns,
			{
				id: turnId,
				index: this.sequence,
				startedAt: Date.now(),
				userMessageId,
				steps: [],
			},
		]
		this.sequence += 1
		if (this.turns.length > this.config.maxTurns) {
			this.turns = this.turns.slice(this.turns.length - this.config.maxTurns)
		}
		this.commit()
	}

	endTurn(turnId: string, result: TurnResult): void {
		const changed = this.mutateTurn(turnId, (turn) => ({
			...turn,
			endedAt: Date.now(),
			result,
		}))
		if (changed) this.commit()
	}

	startStep(input: TraceStepInput): void {
		if (!this.enabled) return
		const changed = this.mutateTurn(input.turnId, (turn) => ({
			...turn,
			steps: [
				...turn.steps,
				{
					id: input.stepId,
					turnId: input.turnId,
					index: turn.steps.length,
					startedAt: Date.now(),
					prompt: input.prompt,
					request: {
						messages: [...input.messages],
						toolCount: input.toolCount,
						...(input.visualContexts?.length
							? { visualContexts: input.visualContexts.map((info) => ({ ...info })) }
							: {}),
						...(input.generation ? { generation: { ...input.generation } } : {}),
					},
					toolCalls: [],
					timing: {},
					...(input.compression ? { compression: input.compression } : {}),
				},
			],
		}))
		if (changed) this.commit()
	}

	/** 只记首字时间，后续增量不再触发通知 */
	markToken(turnId: string, stepId: string, kind: 'text' | 'reasoning'): void {
		if (!this.enabled) return
		const changed = this.mutateStep(turnId, stepId, (step) => {
			if (kind === 'text') {
				if (step.timing.firstTokenAt !== undefined) return null
				return { ...step, timing: { ...step.timing, firstTokenAt: Date.now() } }
			}
			if (step.timing.firstReasoningAt !== undefined) return null
			return { ...step, timing: { ...step.timing, firstReasoningAt: Date.now() } }
		})
		if (changed) this.commit()
	}

	finishStep(turnId: string, stepId: string, input: TraceStepResultInput): void {
		const changed = this.mutateStep(turnId, stepId, (step) => {
			const budget = this.config.maxBytesPerStep
			const rawRequest =
				input.rawRequest !== undefined ? clip(input.rawRequest, budget) : undefined
			const remaining = budget - (rawRequest?.bytes ?? 0)
			const rawResponse =
				input.rawResponse !== undefined
					? clip(input.rawResponse, Math.max(0, remaining))
					: undefined
			return {
				...step,
				endedAt: Date.now(),
				...(input.response ? { response: input.response } : {}),
				...(rawRequest
					? { rawRequest: { text: rawRequest.text, truncated: rawRequest.truncated } }
					: {}),
				...(rawResponse
					? { rawResponse: { text: rawResponse.text, truncated: rawResponse.truncated } }
					: {}),
			}
		})
		if (changed) this.commit()
	}

	failStep(turnId: string, stepId: string, error: AgentErrorInfo): void {
		const changed = this.mutateStep(turnId, stepId, (step) => ({
			...step,
			endedAt: Date.now(),
			error,
		}))
		if (changed) this.commit()
	}

	startTool(input: TraceToolInput): void {
		if (!this.enabled) return
		const entry: TraceToolCall = {
			id: input.id,
			name: input.name,
			args: input.args,
			isError: false,
			durationMs: 0,
			nested: input.nested,
			startedAt: Date.now(),
			...(input.parentId ? { parentId: input.parentId } : {}),
		}
		const changed = this.mutateStep(input.turnId, input.stepId, (step) => ({
			...step,
			toolCalls: [...step.toolCalls, entry],
		}))
		if (changed) this.commit()
	}

	/** 补齐工具结果：已有开始记录的收尾，没有开始记录的补一条完整记录 */
	finishTool(input: TraceToolResultInput): void {
		const endedAt = Date.now()
		const changed = this.mutateStep(input.turnId, input.stepId, (step) => {
			const index = step.toolCalls.findIndex((call) => call.id === input.id)
			if (index < 0) {
				return {
					...step,
					toolCalls: [
						...step.toolCalls,
						{
							id: input.id,
							name: input.name ?? '',
							args: {},
							content: input.content,
							isError: input.isError,
							durationMs: input.durationMs ?? 0,
							nested: false,
							startedAt: endedAt,
							endedAt,
						},
					],
				}
			}
			const call = step.toolCalls[index]
			const toolCalls = [...step.toolCalls]
			toolCalls[index] = {
				...call,
				content: input.content,
				isError: input.isError,
				durationMs: input.durationMs ?? endedAt - call.startedAt,
				endedAt,
			}
			return { ...step, toolCalls }
		})
		if (changed) this.commit()
	}

	/** 历史被整体重写时清空，避免轨迹与 messages 对不上 */
	clear(): void {
		if (this.turns.length === 0) return
		this.turns = []
		this.sequence = 0
		this.commit()
	}

	dispose(): void {
		this.listeners.clear()
	}

	private mutateTurn(turnId: string, patch: (turn: TraceTurn) => TraceTurn | null): boolean {
		const index = this.turns.findIndex((turn) => turn.id === turnId)
		if (index < 0) return false
		const next = patch(this.turns[index])
		if (!next) return false
		const turns = [...this.turns]
		turns[index] = next
		this.turns = turns
		return true
	}

	private mutateStep(
		turnId: string,
		stepId: string,
		patch: (step: TraceStep) => TraceStep | null
	): boolean {
		return this.mutateTurn(turnId, (turn) => {
			const index = turn.steps.findIndex((step) => step.id === stepId)
			if (index < 0) return null
			const next = patch(turn.steps[index])
			if (!next) return null
			const steps = [...turn.steps]
			steps[index] = next
			return { ...turn, steps }
		})
	}

	private commit(): void {
		this.cached = null
		if (this.listeners.size === 0) return
		const trace = this.trace
		for (const listener of [...this.listeners]) suppress(() => listener(trace))
	}
}
