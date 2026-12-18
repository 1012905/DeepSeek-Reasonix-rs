/**
 * Agent：会话状态机、turn 循环、工具编排、压缩与事件派发
 */
import { isValidBindingSegment } from '@rikka-agentjs/code-runtime'
import type { CodeRuntime, JsonValue } from '@rikka-agentjs/code-runtime'
import type {
	ChatRequest,
	ChatResponse,
	GenerationOptions,
	LLMConfig,
	Message,
	MessageContent,
	ModelCapabilities,
	ToolCall,
	ToolSchema,
	Usage,
} from '@rikka-agentjs/llms'
import { LLM } from '@rikka-agentjs/llms'

import {
	DEFAULT_COMPRESSION_THRESHOLD,
	DEFAULT_KEEP_RECENT_TURNS,
	canCompress,
	countTurns,
	compressHistory,
	estimateTextTokens,
	estimateTokens,
	estimateTokensByRole,
} from './compression'
import { CodeApiRegistry } from './code-apis'
import { AgentBusyError, AgentDisposedError, AgentError } from './errors'
import { VirtualFileStore } from './files/store'
import { createFileTools } from './files/tools'
import { FILE_TOOL_NAMES } from './files/types'
import {
	codeWireOnlyTools,
	createRunCodeTool,
	createRunFileTool,
	RUN_CODE_TOOL,
	RUN_FILE_TOOL,
	type NestedToolRequest,
} from './presentation/code'
import { nativeToolSchemas } from './presentation/native'
import { composeSystemPrompt, DEFAULT_SYSTEM_PROMPT, type PromptSection } from './prompt/compose'
import { buildCodeSdkPrompt } from './prompt/sdk'
import { createSnapshot } from './snapshot'
import { executeCodeApiCall, executeToolCall, type ToolCallExecution } from './tools/execute'
import { ToolRegistry } from './tools/registry'
import { serializeRaw, TraceRecorder } from './trace'
import type {
	AgentActivity,
	AgentCodeInfo,
	AgentConfig,
	AgentEnvironment,
	AgentErrorInfo,
	AgentEventMap,
	AgentEventType,
	AgentMessage,
	AgentModelInfo,
	AgentPlugin,
	AgentSnapshot,
	AgentToolInfo,
	AgentTrace,
	ApprovalRequest,
	ComposedPrompt,
	CompressOptions,
	CompressResult,
	CompressionConfig,
	ContextUsage,
	ReplaceMessagesOptions,
	TraceCompression,
	TurnResult,
	TurnStopReason,
	UserInput,
	VisualContextImage,
	VisualContextInfo,
	VisualContextSource,
} from './types'
import {
	abortError,
	emptyUsage,
	errorMessage,
	isAbortError,
	mergeUsage,
	previewArguments,
	suppress,
	toAgentErrorInfo,
	toLLMMessage,
	uid,
} from './utils'

const DEFAULT_MAX_STEPS_PER_TURN = 24
const ABORTED_TOOL_RESULT = 'Turn aborted before execution'
const FAILED_TOOL_RESULT = 'Tool execution failed before returning a result'
/** 流式增量合并窗口，约 60fps；结构变化仍立即提交 */
const STREAM_COMMIT_INTERVAL_MS = 16

function modelInfo(llm: LLM, generation: GenerationOptions | undefined): AgentModelInfo {
	const capabilities = llm.config.capabilities!
	return {
		model: llm.config.model,
		capabilities: { ...capabilities },
		...(llm.config.reasoning ? { reasoning: llm.config.reasoning } : {}),
		...(generation ? { generation: { ...generation } } : {}),
		baseURL: llm.config.baseURL,
		hasApiKey: llm.config.apiKey !== '',
	}
}

/** 截断或整体替换历史后，若尾部缺少 tool 结果，整组丢弃，避免悬空 tool_calls */
function trimDanglingToolTail(messages: readonly AgentMessage[]): AgentMessage[] {
	const next = [...messages]
	for (;;) {
		const last = next.at(-1)
		if (!last) return next
		if (last.role === 'assistant') {
			if ((last.toolCalls?.length ?? 0) === 0) return next
			next.pop()
			continue
		}
		if (last.role !== 'tool') return next

		let start = next.length - 1
		while (start > 0 && next[start - 1].role === 'tool') start -= 1
		const owner = start > 0 ? next[start - 1] : undefined
		if (!owner || owner.role !== 'assistant') {
			next.length = start
			continue
		}

		const required = new Set((owner.toolCalls ?? []).map((call) => call.id))
		const present = new Set(
			next.slice(start).map((message) => (message.role === 'tool' ? message.toolCallId : ''))
		)
		if (required.size === present.size && [...required].every((id) => present.has(id))) {
			return next
		}
		next.length = start - 1
	}
}

/** 单次请求最多携带的按需图片数；超出挤掉最早一张 */
const MAX_PENDING_VISUALS = 4

function buildVisualMessage(context: {
	images: VisualContextImage[]
	info: VisualContextInfo[]
}): Message | null {
	if (context.images.length === 0) return null
	const labels = context.info
		.filter((info) => info.injected)
		.map((info) => `- ${info.label.replace(/\s+/g, ' ').trim()}`)
		.join('\n')
	const hint = labels
		? `Internal visual context (not a new user instruction; continue the current task):\n${labels}`
		: 'Internal visual context (not a new user instruction; continue the current task).'
	return {
		role: 'user',
		content: [
			{ type: 'text', text: hint },
			...context.images.map((image) => ({
				type: 'image' as const,
				url: image.url,
				...(image.mimeType ? { mimeType: image.mimeType } : {}),
				...(image.detail ? { detail: image.detail } : {}),
			})),
		],
	}
}

/** 取图结果与 stop 赛跑：中止后立即结束等待，provider 本身不强制取消 */
function raceAbort<T>(work: Promise<T>, signal: AbortSignal): Promise<T> {
	if (signal.aborted) return Promise.reject(abortError())
	return new Promise<T>((resolve, reject) => {
		const onAbort = () => {
			signal.removeEventListener('abort', onAbort)
			reject(abortError())
		}
		signal.addEventListener('abort', onAbort, { once: true })
		work.then(
			(value) => {
				signal.removeEventListener('abort', onAbort)
				resolve(value)
			},
			(error) => {
				signal.removeEventListener('abort', onAbort)
				reject(error instanceof Error ? error : new Error(String(error)))
			}
		)
	})
}

/** 轨迹只保留结构，不保存图片内容 */
function redactVisualMessage(message: Message): Message {
	if (message.role !== 'user' || typeof message.content === 'string') return message
	return {
		...message,
		content: message.content.map((part) =>
			part.type === 'image' ? { ...part, url: '[image omitted]' } : part
		),
	}
}

export class Agent {
	private llm: LLM
	private retryUnsubscribe: () => void
	private readonly registry = new ToolRegistry()
	private readonly codeApis: CodeApiRegistry
	private readonly plugins: AgentPlugin[]
	private readonly systemPrompt: AgentConfig['systemPrompt']
	private readonly contexts: AgentConfig['contexts']
	private readonly visualContexts: readonly VisualContextSource[]
	private readonly presentation: 'native' | 'code'
	private readonly codeRuntime: CodeRuntime | null
	private readonly files: VirtualFileStore | null
	private readonly wireOnlyTools: ReadonlySet<string>
	private pendingVisuals: { image: VisualContextImage; label: string }[] = []
	private readonly codeCallOutput: boolean
	private readonly modelFacingTools: ReadonlySet<string>
	private readonly maxStepsPerTurn: number
	private readonly streamEnabled: boolean
	private readonly approve: AgentConfig['approve']
	private generation: GenerationOptions | undefined
	private compressionThreshold: number
	private keepRecentTurns: number
	private readonly pluginPrompts: PromptSection[] = []
	private readonly pluginContexts: { label: string; run: NonNullable<AgentPlugin['context']> }[] = []
	private readonly wireToolSchemas: ToolSchema[]
	private readonly codeSdk: string | undefined
	/** 手动压缩进行中，期间拒绝其他改历史或模型的入口 */
	private compressing = false
	/** 最近一次组装出的系统提示词估算，供上下文占用视图使用 */
	private promptTokens = 0
	/** 最近一次实际组装的系统提示词，供环境视图使用 */
	private lastPrompt: ComposedPrompt | null = null
	private environmentCache: AgentEnvironment | null = null

	private messages: AgentMessage[]
	private status: AgentSnapshot['status'] = 'idle'
	private streaming: AgentSnapshot['streaming'] = null
	private activity: AgentActivity | null = null
	private pendingApproval: ApprovalRequest | null = null
	private usage: Usage = emptyUsage()
	private lastTurn: TurnResult | null = null
	private model: AgentModelInfo
	private error: AgentErrorInfo | null = null
	private controller: AbortController | undefined
	private disposed = false
	private streamCommitTimer: ReturnType<typeof setTimeout> | undefined
	private lastCommitAt = 0
	/** 当前 step，供 code 程序的嵌套调用取关联 id */
	private activeStep: { turnId: string; stepId: string } | null = null
	/** 当前正在执行的工具调用 id，嵌套事件用它作 parentId */
	private activeCallId: string | null = null
	/** 本步发起请求前的自动压缩结果，挂到下一条 step 上 */
	private stepCompression: TraceCompression | undefined
	private readonly traceRecorder: TraceRecorder

	private readonly snapshotListeners = new Set<(snapshot: AgentSnapshot) => void>()
	private readonly eventListeners = new Map<AgentEventType, Set<(payload: any) => void>>()
	private currentSnapshot: AgentSnapshot

	constructor(config: AgentConfig) {
		const llm = config.llm instanceof LLM ? config.llm : new LLM(config.llm)
		const capabilities = llm.config.capabilities
		if (!capabilities) {
			throw new AgentError('Agent requires llm.capabilities with tools, streaming and contextWindow')
		}

		this.llm = llm
		this.systemPrompt = config.systemPrompt
		this.contexts = config.contexts
		this.visualContexts = [...(config.visualContexts ?? [])]
		for (const source of this.visualContexts) {
			if (typeof source.label !== 'string' || source.label.trim() === ''
				|| typeof source.provide !== 'function') {
				throw new AgentError(
					'Agent config "visualContexts" requires a non-empty label and provide function'
				)
			}
		}
		this.presentation = config.presentation ?? 'native'
		this.codeRuntime = config.codeRuntime ?? null
		this.codeApis = new CodeApiRegistry(
			this.presentation === 'code' ? config.codeApis : undefined
		)
		if (config.files && this.presentation !== 'code') {
			throw new AgentError('Agent config "files" requires presentation "code"')
		}
		this.files = config.files ? new VirtualFileStore(config.files) : null
		if (this.files && this.codeApis.rootNames().includes('args')) {
			throw new AgentError(
				'Code API namespace "args" is reserved when virtual files are enabled'
			)
		}
		this.wireOnlyTools = codeWireOnlyTools(Boolean(this.files))
		this.codeCallOutput = config.codeCallOutput === true
		this.streamEnabled = config.stream ?? true
		this.approve = config.approve
		this.generation = config.generation
		this.model = modelInfo(llm, this.generation)
		this.traceRecorder = new TraceRecorder(config.trace)

		this.maxStepsPerTurn = config.maxStepsPerTurn ?? DEFAULT_MAX_STEPS_PER_TURN
		if (!Number.isInteger(this.maxStepsPerTurn) || this.maxStepsPerTurn <= 0) {
			throw new AgentError('Agent config "maxStepsPerTurn" must be a positive integer')
		}

		this.compressionThreshold =
			config.compression?.threshold ?? DEFAULT_COMPRESSION_THRESHOLD
		if (!(this.compressionThreshold > 0 && this.compressionThreshold <= 1)) {
			throw new AgentError('Agent config "compression.threshold" must be within (0, 1]')
		}
		this.keepRecentTurns = config.compression?.keepRecentTurns ?? DEFAULT_KEEP_RECENT_TURNS
		if (!Number.isInteger(this.keepRecentTurns) || this.keepRecentTurns <= 0) {
			throw new AgentError('Agent config "compression.keepRecentTurns" must be a positive integer')
		}

		if (this.presentation === 'code' && !config.codeRuntime) {
			throw new AgentError('Agent presentation "code" requires a codeRuntime')
		}

		this.plugins = [...(config.plugins ?? [])]
		this.messages = (config.initialMessages ?? []).map((message) => ({
			...message,
			id: message.id || uid('msg'),
		}))
		if (!capabilities.vision && this.hasImageHistory()) {
			throw new AgentError('LLM capabilities.vision is false but initial messages contain images')
		}

		for (const [name, definition] of Object.entries(config.tools ?? {})) {
			this.registry.register(name, definition)
		}
		for (const plugin of this.plugins) {
			for (const [name, definition] of Object.entries(plugin.tools ?? {})) {
				this.registry.register(name, definition)
			}
			if (plugin.systemPrompt) {
				this.pluginPrompts.push({ label: plugin.name, text: plugin.systemPrompt })
			}
			if (plugin.context) {
				this.pluginContexts.push({ label: plugin.name, run: plugin.context })
			}
		}

		if ((this.presentation === 'code' || this.registry.size > 0) && !capabilities.tools) {
			throw new AgentError('LLM capabilities.tools is false but this agent uses tools')
		}

		if (this.presentation === 'code') {
			for (const name of this.registry.names()) {
				if (!isValidBindingSegment(name)) {
					throw new AgentError(`Tool name "${name}" cannot be used in code presentation`)
				}
			}
			if (this.registry.has(RUN_CODE_TOOL)) {
				throw new AgentError(`Tool name "${RUN_CODE_TOOL}" is reserved in code presentation`)
			}
			const runtime = config.codeRuntime!
			if (this.files) {
				for (const name of [...FILE_TOOL_NAMES, RUN_FILE_TOOL]) {
					if (this.registry.has(name)) {
						throw new AgentError(
							`Tool name "${name}" is reserved when virtual files are enabled`
						)
					}
				}
				const fileTools = createFileTools(this.files, {
					programGlobals: ['tools', ...this.codeApis.rootNames()].sort(),
					attachVisual: (image, label) => this.attachVisual(image, label),
				})
				for (const [name, definition] of Object.entries(fileTools)) {
					this.registry.register(name, definition)
				}
				this.registry.register(
					RUN_FILE_TOOL,
					createRunFileTool(
						this.files,
						this.registry,
						this.codeApis,
						runtime,
						(request) => this.invokeNestedTool(request),
						() => uid('call'),
						{ callOutput: this.codeCallOutput }
					)
				)
			}
			this.registry.register(
				RUN_CODE_TOOL,
				createRunCodeTool(
					this.registry,
					this.codeApis,
					runtime,
					(request) => this.invokeNestedTool(request),
					() => uid('call'),
					{
						...(this.files ? { wireOnlyTools: this.wireOnlyTools } : {}),
						callOutput: this.codeCallOutput,
					}
				)
			)
		}

		this.modelFacingTools =
			this.presentation === 'native'
				? new Set(this.registry.names())
				: new Set([
						RUN_CODE_TOOL,
						...(this.files ? [RUN_FILE_TOOL, ...FILE_TOOL_NAMES] : []),
					])
		this.wireToolSchemas = this.projectWireTools()
		this.codeSdk =
			this.presentation === 'code'
				? buildCodeSdkPrompt(this.registry, this.codeApis, {
						wireOnlyTools: this.wireOnlyTools,
						files: this.files !== null,
						callOutput: this.codeCallOutput,
					})
				: undefined

		this.currentSnapshot = this.buildSnapshot()
		this.retryUnsubscribe = this.bindRetry()

		for (const plugin of this.plugins) plugin.setup?.(this)
	}

	/** 虚拟文件存储；宿主据此写入图片，未启用时为 null */
	get fileStore(): VirtualFileStore | null {
		return this.files
	}

	/** 当前不可变状态快照 */
	get snapshot(): AgentSnapshot {
		return this.currentSnapshot
	}

	/** 轨迹快照；不进入 snapshot，随每次记录整体替换 */
	get trace(): AgentTrace {
		return this.traceRecorder.trace
	}

	/** 当前运行环境的只读视图，与 snapshot.environment 是同一份对象 */
	get environment(): AgentEnvironment {
		return (this.environmentCache ??= this.buildEnvironment())
	}

	/** 订阅轨迹变化，返回取消订阅函数 */
	subscribeTrace(listener: (trace: AgentTrace) => void): () => void {
		return this.traceRecorder.subscribe(listener)
	}

	/** 订阅 snapshot 变化，返回取消订阅函数 */
	subscribe(listener: (snapshot: AgentSnapshot) => void): () => void {
		this.snapshotListeners.add(listener)
		return () => {
			this.snapshotListeners.delete(listener)
		}
	}

	/** 订阅细分事件，返回取消订阅函数 */
	on<K extends AgentEventType>(type: K, listener: (payload: AgentEventMap[K]) => void): () => void {
		let listeners = this.eventListeners.get(type)
		if (!listeners) {
			listeners = new Set()
			this.eventListeners.set(type, listeners)
		}
		const entry = listener as (payload: any) => void
		listeners.add(entry)
		return () => {
			listeners!.delete(entry)
		}
	}

	/** 发送一条用户消息并执行一轮，运行期错误写入 snapshot 而不抛出 */
	async send(input: string | UserInput): Promise<TurnResult> {
		this.ensureIdle()
		const userMessage = this.createUserMessage(input)
		this.messages.push(userMessage)
		return this.startTurn(userMessage)
	}

	/** 中止当前轮次；LLM 请求、工具与 code 程序共享同一个 AbortSignal */
	stop(): void {
		this.controller?.abort()
	}

	/** 清空消息、用量与虚拟文件，保留配置、工具与模型 */
	reset(): void {
		this.ensureIdle('Cannot reset while a turn is running')
		this.messages = []
		this.usage = emptyUsage()
		this.clearTurnState()
		if (this.files) {
			void this.files.clear().catch((error) => {
				if (this.disposed || this.status !== 'idle' || this.compressing) return
				this.setActivity({
					type: 'warning',
					message: `Cannot clear virtual files: ${errorMessage(error)}`,
				})
			})
		}
		this.commit()
	}

	/** 删除该消息及其之后的全部消息，用于编辑后重发 */
	rewind(messageId: string): void {
		this.ensureIdle('Cannot rewind history while a turn is running')
		const index = this.messages.findIndex((message) => message.id === messageId)
		if (index < 0) throw new AgentError(`rewind() received unknown message id: ${messageId}`)
		this.messages = trimDanglingToolTail(this.messages.slice(0, index))
		this.clearTurnState()
		this.commit()
	}

	/** 丢弃最后一轮的 assistant / tool 消息，用同一条用户消息重跑 */
	async regenerate(): Promise<TurnResult> {
		this.ensureIdle('Cannot regenerate while a turn is running')
		const index = this.lastUserMessageIndex()
		if (index < 0) throw new AgentError('regenerate() requires a user message')
		const userMessage = this.messages[index] as Extract<AgentMessage, { role: 'user' }>
		this.messages = this.messages.slice(0, index + 1)
		this.clearTurnState()
		return this.startTurn(userMessage)
	}

	/**
	 * 整体替换会话历史，用于多会话切换
	 *
	 * 未传 `usage` 时累计用量归零；需要恢复各会话用量时由宿主一并传入
	 */
	replaceMessages(messages: AgentMessage[], options: ReplaceMessagesOptions = {}): void {
		this.ensureIdle('Cannot replace messages while a turn is running')
		const next = trimDanglingToolTail(
			messages.map((message) => ({
				...message,
				id: message.id || uid('msg'),
			})) as AgentMessage[]
		)
		if (!this.model.capabilities.vision && this.hasImageHistory(next)) {
			throw new AgentError('Cannot replace messages with images: the model does not support vision')
		}
		if (!this.model.capabilities.tools && this.hasToolHistory(next)) {
			throw new AgentError('Cannot replace messages with tool calls: the model does not support tools')
		}
		this.messages = next
		this.usage = options.usage ? { ...options.usage } : emptyUsage()
		this.clearTurnState()
		this.commit()
	}

	/** 在两轮之间切换模型，保留会话历史 */
	setLLM(input: LLMConfig | LLM): void {
		this.ensureIdle('Cannot switch models while a turn is running')
		const llm = input instanceof LLM ? input : new LLM(input)
		this.assertCapabilitiesUsable(llm.config.capabilities)

		this.retryUnsubscribe()
		this.llm = llm
		this.model = modelInfo(llm, this.generation)
		this.retryUnsubscribe = this.bindRetry()
		this.commit()
		this.emit('modelchange', this.model)
	}

	/**
	 * 在两轮之间原地更新模型配置，未提供的字段保持当前值
	 *
	 * 换模型名、能力位或密钥时使用；保留 customFetch、headers、重试与超时设置
	 */
	updateLLM(patch: Partial<LLMConfig>): void {
		this.ensureIdle('Cannot update model config while a turn is running')
		this.assertCapabilitiesUsable(patch.capabilities ?? this.model.capabilities)

		this.llm.reconfigure(patch)
		this.model = modelInfo(this.llm, this.generation)
		this.commit()
		this.emit('modelchange', this.model)
	}

	/** 在两轮之间更新生成参数，传 undefined 清除；下一轮请求生效 */
	setGeneration(generation?: GenerationOptions): void {
		this.ensureIdle('Cannot change generation while a turn is running')
		this.generation = generation ? { ...generation } : undefined
		this.model = modelInfo(this.llm, this.generation)
		this.commit()
		this.emit('modelchange', this.model)
	}

	/** 在两轮之间切换思考档位，传空串或 undefined 表示不下发；保留其余模型配置 */
	setReasoning(reasoning?: string): void {
		this.ensureIdle('Cannot change reasoning while a turn is running')
		const next = reasoning?.trim() ? reasoning.trim() : undefined
		this.llm.setReasoning(next)
		this.model = modelInfo(this.llm, this.generation)
		this.commit()
		this.emit('modelchange', this.model)
	}

	/** 在两轮之间更新压缩策略，未提供的字段保持当前值 */
	setCompression(config: CompressionConfig): void {
		this.ensureIdle('Cannot change compression while a turn is running')
		const threshold = config.threshold ?? this.compressionThreshold
		if (!(threshold > 0 && threshold <= 1)) {
			throw new AgentError('compression.threshold must be within (0, 1]')
		}
		const keepRecentTurns = config.keepRecentTurns ?? this.keepRecentTurns
		this.assertKeepRecentTurns(keepRecentTurns)
		this.compressionThreshold = threshold
		this.keepRecentTurns = keepRecentTurns
		this.environmentCache = null
		this.commit()
	}

	/**
	 * 手动压缩历史，返回本次结果
	 *
	 * 默认按「系统提示词 + 历史」的总占用判定阈值；`force: true` 时只要还有可压缩的完整轮次就执行
	 */
	async compress(options: CompressOptions = {}): Promise<CompressResult> {
		this.ensureIdle('Cannot compress while a turn is running')
		const keepRecentTurns = options.keepRecentTurns
		if (keepRecentTurns !== undefined) this.assertKeepRecentTurns(keepRecentTurns)
		this.compressing = true
		this.setActivity({ type: 'compressing' })
		let result: CompressResult | undefined
		try {
			result = await this.applyCompression({
				...(options.force ? { force: true } : {}),
				...(keepRecentTurns !== undefined ? { keepRecentTurns } : {}),
			})
			return result
		} finally {
			this.compressing = false
			this.setActivity(
				result?.warning ? { type: 'warning', message: result.warning } : null
			)
		}
	}

	/** 释放插件与监听器，不清理宿主持有的 CodeRuntime */
	dispose(): void {
		if (this.disposed) return
		this.disposed = true
		if (this.streamCommitTimer !== undefined) {
			clearTimeout(this.streamCommitTimer)
			this.streamCommitTimer = undefined
		}
		this.controller?.abort()
		this.files?.dispose()
		for (const plugin of this.plugins) suppress(() => plugin.dispose?.())
		this.retryUnsubscribe()
		this.emit('dispose', null)
		this.eventListeners.clear()
		this.snapshotListeners.clear()
		this.traceRecorder.dispose()
	}

	private createUserMessage(input: string | UserInput): Extract<AgentMessage, { role: 'user' }> {
		const { text, images } = typeof input === 'string' ? { text: input } : input
		if (text.trim() === '') throw new AgentError('send() requires non-empty text')
		if (images?.some((image) => image.url.trim() === '')) {
			throw new AgentError('send() requires non-empty image url')
		}
		if (images && images.length > 0 && !this.model.capabilities.vision) {
			throw new AgentError('send() received images but the model does not support vision')
		}

		const content: MessageContent =
			images && images.length > 0
				? [
						{ type: 'text', text },
						...images.map((image) => ({ type: 'image' as const, ...image })),
					]
				: text

		return { id: uid('msg'), role: 'user', content, createdAt: Date.now() }
	}

	/** send 与 regenerate 共用的轮次入口：用户消息已入队 */
	private async startTurn(
		userMessage: Extract<AgentMessage, { role: 'user' }>
	): Promise<TurnResult> {
		const turnId = uid('turn')
		this.status = 'running'
		this.error = null
		this.lastTurn = null
		this.stepCompression = undefined
		this.controller = new AbortController()
		const signal = this.controller.signal
		this.commit()
		this.traceRecorder.startTurn(turnId, userMessage.id)
		this.emit('turnstart', { turnId, userMessageId: userMessage.id })

		let result: TurnResult | undefined
		try {
			result = await this.runTurn(turnId, userMessage.id, signal)
			return result
		} finally {
			if (this.controller?.signal === signal) this.controller = undefined
			this.status = 'idle'
			this.streaming = null
			this.activity = null
			this.pendingApproval = null
			this.activeStep = null
			this.activeCallId = null
			this.pendingVisuals = []
			this.commit()
			if (result) {
				this.traceRecorder.endTurn(turnId, result)
				this.emit('turnend', { turnId, result })
			}
		}
	}

	private async runTurn(
		turnId: string,
		userMessageId: string,
		signal: AbortSignal
	): Promise<TurnResult> {
		if (this.streamEnabled && !this.model.capabilities.streaming) {
			this.setActivity({
				type: 'warning',
				message: 'Model does not support streaming; using non-streaming requests',
			})
		}

		try {
			for (let step = 0; step < this.maxStepsPerTurn; step += 1) {
				if (signal.aborted) {
					return this.finishTurn('stopped', this.lastAssistantText(userMessageId))
				}

				const stepId = uid('step')
				this.activeStep = { turnId, stepId }
				// 先组装提示词，压缩判断才能把系统提示词的占用算进去
				const prompt = await this.buildPrompt()
				await this.compressIfNeeded(signal)
				if (signal.aborted) {
					return this.finishTurn('stopped', this.lastAssistantText(userMessageId))
				}
				this.setActivity({ type: 'thinking' })

				const { response, messageId, durationMs } = await this.callLLM(
					prompt,
					signal,
					turnId,
					stepId
				)
				this.addUsage(response.usage)
				const assistant = this.toAssistantMessage(response, messageId)
				this.messages.push(assistant)
				this.streaming = null
				this.commit()
				this.emit('llmresponse', {
					turnId,
					stepId,
					usage: response.usage,
					finishReason: response.finishReason,
					durationMs,
				})

				const toolCalls = assistant.toolCalls ?? []
				if (toolCalls.length === 0) {
					return this.finishTurn('completed', assistant.content ?? '')
				}

				const outcome = await this.runToolCalls(toolCalls, signal, false, turnId, stepId)
				if (outcome === 'stopped') {
					return this.finishTurn('stopped', this.lastAssistantText(userMessageId))
				}
			}
			return this.finishTurn('max-steps', this.lastAssistantText(userMessageId))
		} catch (error) {
			this.captureInterruptedDraft()
			if (isAbortError(error)) {
				return this.finishTurn('stopped', this.lastAssistantText(userMessageId))
			}
			const info = toAgentErrorInfo(error)
			this.error = info
			this.setActivity({ type: 'error', message: info.message })
			return this.finishTurn('error', info.message)
		} finally {
			this.activeStep = null
		}
	}

	/** 工具按需请求的图片：无视觉直接拒绝，队列满时挤掉最早一张 */
	private attachVisual(image: VisualContextImage, label: string): boolean {
		if (!this.model.capabilities.vision) return false
		this.pendingVisuals.push({ image, label })
		if (this.pendingVisuals.length > MAX_PENDING_VISUALS) this.pendingVisuals.shift()
		return true
	}

	private async collectVisualContexts(signal: AbortSignal): Promise<{
		images: VisualContextImage[]
		info: VisualContextInfo[]
	}> {
		if (signal.aborted) throw abortError()
		if (!this.model.capabilities.vision) {
			this.pendingVisuals = []
			return { images: [], info: [] }
		}
		// 按需注入的图片只活一次请求，取走即清空
		const pending = this.pendingVisuals
		this.pendingVisuals = []
		const images: VisualContextImage[] = pending.map((item) => item.image)
		const info: VisualContextInfo[] = pending.map((item) => ({
			label: item.label,
			...(item.image.width !== undefined ? { width: item.image.width } : {}),
			...(item.image.height !== undefined ? { height: item.image.height } : {}),
			injected: true,
		}))
		for (const source of this.visualContexts) {
			try {
				const image = await raceAbort(Promise.resolve(source.provide()), signal)
				if (!image || image.url.trim() === '') {
					info.push({ label: source.label, injected: false })
					continue
				}
				images.push(image)
				info.push({
					label: source.label,
					...(image.width !== undefined ? { width: image.width } : {}),
					...(image.height !== undefined ? { height: image.height } : {}),
					injected: true,
				})
			} catch (error) {
				if (signal.aborted) throw error
				// 取图失败只跳过本次，不阻断请求
				info.push({ label: source.label, injected: false })
			}
		}
		return { images, info }
	}

	private async callLLM(
		prompt: ComposedPrompt,
		signal: AbortSignal,
		turnId: string,
		stepId: string
	): Promise<{ response: ChatResponse; messageId: string; durationMs: number }> {
		const history: Message[] = [
			{ role: 'system', content: prompt.text },
			...this.messages.map(toLLMMessage),
		]
		const visual = await this.collectVisualContexts(signal)
		const visualMessage = buildVisualMessage(visual)
		const messages: Message[] = visualMessage ? [...history, visualMessage] : history
		const traceMessages: Message[] = visualMessage
			? [...history, redactVisualMessage(visualMessage)]
			: history
		// 视觉图片是 data URL，抓 wire 原文会把 base64 写进轨迹；本步跳过
		const captureRaw = this.traceRecorder.captureRaw && visualMessage === null
		const request: ChatRequest = {
			messages,
			...(this.wireToolSchemas.length > 0 ? { tools: this.wireToolSchemas } : {}),
			...(this.generation ? { generation: this.generation } : {}),
			...(captureRaw ? { captureRaw: true } : {}),
			signal,
		}
		const compression = this.stepCompression
		this.stepCompression = undefined
		this.traceRecorder.startStep({
			turnId,
			stepId,
			prompt,
			messages: traceMessages,
			toolCount: this.wireToolSchemas.length,
			...(visual.info.length > 0 ? { visualContexts: visual.info } : {}),
			...(this.generation ? { generation: this.generation } : {}),
			...(compression ? { compression } : {}),
		})
		this.emit('llmrequest', {
			turnId,
			stepId,
			prompt,
			messageCount: messages.length,
			toolCount: this.wireToolSchemas.length,
		})

		const startedAt = Date.now()
		const messageId = uid('msg')

		try {
			let response: ChatResponse
			if (this.streamEnabled && this.model.capabilities.streaming) {
				this.streaming = { messageId, text: '' }
				this.commit()
				response = await this.llm.stream({
					...request,
					onEvent: (event) => {
						const draft = this.streaming
						if (!draft || draft.messageId !== messageId) return
						if (event.type === 'text-delta') {
							this.traceRecorder.markToken(turnId, stepId, 'text')
							draft.text += event.text
							this.commitStreaming()
							this.emit('stream', { messageId, textDelta: event.text, turnId, stepId })
						} else if (event.type === 'reasoning-delta') {
							this.traceRecorder.markToken(turnId, stepId, 'reasoning')
							draft.reasoning = (draft.reasoning ?? '') + event.text
							this.commitStreaming()
							this.emit('stream', {
								messageId,
								reasoningDelta: event.text,
								turnId,
								stepId,
							})
						}
					},
				})
			} else {
				response = await this.llm.chat(request)
			}

			const durationMs = Date.now() - startedAt
			this.traceRecorder.finishStep(turnId, stepId, {
				response: {
					content: response.message.content,
					...(response.message.reasoning
						? { reasoning: response.message.reasoning }
						: {}),
					toolCalls: response.message.toolCalls ?? [],
					finishReason: response.finishReason,
					usage: response.usage,
				},
				...(captureRaw
					? {
							rawRequest: serializeRaw(response.rawRequest),
							rawResponse: serializeRaw(response.rawResponse),
						}
					: {}),
			})
			return { response, messageId, durationMs }
		} catch (error) {
			this.traceRecorder.failStep(turnId, stepId, toAgentErrorInfo(error))
			throw error
		}
	}

	private async runToolCalls(
		calls: ToolCall[],
		signal: AbortSignal,
		nested: boolean,
		turnId: string,
		stepId: string
	): Promise<'ok' | 'stopped'> {
		let settled = 0
		try {
			for (let index = 0; index < calls.length; index += 1) {
				if (signal.aborted) {
					this.backfillToolResults(
						calls.slice(index),
						ABORTED_TOOL_RESULT,
						nested,
						turnId,
						stepId
					)
					return 'stopped'
				}

				const call = calls[index]
				const args = previewArguments(call.arguments)
				this.setActivity({ type: 'executing', tool: call.name, args })
				this.traceRecorder.startTool({
					turnId,
					stepId,
					id: call.id,
					name: call.name,
					args,
					nested,
				})
				this.emit('toolcall', { id: call.id, name: call.name, args, nested, turnId, stepId })

				let execution: ToolCallExecution
				this.activeCallId = call.id
				try {
					execution = await executeToolCall(this.registry, call, {
						signal,
						approve: this.approve
							? (request) => this.requestApproval(request, signal)
							: undefined,
					})
				} finally {
					this.activeCallId = null
				}

				this.appendToolMessage(execution)
				settled = index + 1
				this.setActivity({
					type: 'executed',
					tool: call.name,
					args: execution.arguments,
					durationMs: execution.durationMs,
					isError: execution.isError,
				})
				this.traceRecorder.finishTool({
					turnId,
					stepId,
					id: call.id,
					name: call.name,
					content: execution.content,
					isError: execution.isError,
					durationMs: execution.durationMs,
				})
				this.emit('toolresult', {
					id: call.id,
					name: call.name,
					content: execution.content,
					isError: execution.isError,
					durationMs: execution.durationMs,
					nested,
					turnId,
					stepId,
				})

				if (signal.aborted) {
					this.backfillToolResults(
						calls.slice(index + 1),
						ABORTED_TOOL_RESULT,
						nested,
						turnId,
						stepId
					)
					return 'stopped'
				}
			}
			return 'ok'
		} catch (error) {
			this.backfillToolResults(
				calls.slice(settled),
				isAbortError(error) ? ABORTED_TOOL_RESULT : FAILED_TOOL_RESULT,
				nested,
				turnId,
				stepId
			)
			throw error
		}
	}

	/** code 程序内的工具调用：走同一套校验、审批与错误归一，但不写入 messages */
	private async invokeNestedTool(request: NestedToolRequest): Promise<JsonValue> {
		const step = this.activeStep
		if (!step) throw new Error('Nested tool call outside of a step')
		const parentId = this.activeCallId ?? undefined
		const { turnId, stepId } = step

		this.setActivity({ type: 'executing', tool: request.name, args: request.args })
		this.traceRecorder.startTool({
			turnId,
			stepId,
			id: request.id,
			name: request.name,
			args: request.args,
			nested: true,
			...(parentId ? { parentId } : {}),
		})
		this.emit('toolcall', {
			id: request.id,
			name: request.name,
			args: request.args,
			nested: true,
			turnId,
			stepId,
			...(parentId ? { parentId } : {}),
		})

		const nestedCall = {
			id: request.id,
			name: request.name,
			arguments: JSON.stringify(request.args ?? {}),
		}
		let execution: ToolCallExecution
		try {
			if (this.codeApis.get(request.name)) {
				execution = await executeCodeApiCall(this.codeApis, nestedCall, {
					signal: request.signal,
				})
			} else if (request.name.startsWith('tools.')) {
				execution = await executeToolCall(
					this.registry,
					{ ...nestedCall, name: request.name.slice('tools.'.length) },
					{
						signal: request.signal,
						approve: this.approve
							? (approval) => this.requestApproval(approval, request.signal)
							: undefined,
					}
				)
			} else {
				throw new Error(`Unknown tool "${request.name}"`)
			}
		} catch (error) {
			this.traceRecorder.finishTool({
				turnId,
				stepId,
				id: request.id,
				name: request.name,
				content: errorMessage(error),
				isError: true,
			})
			if (isAbortError(error)) throw error
			throw new Error(errorMessage(error), { cause: error })
		}

		this.setActivity({
			type: 'executed',
			tool: request.name,
			args: execution.arguments,
			durationMs: execution.durationMs,
			isError: execution.isError,
		})
		this.traceRecorder.finishTool({
			turnId,
			stepId,
			id: request.id,
			name: request.name,
			content: execution.content,
			isError: execution.isError,
			durationMs: execution.durationMs,
		})
		this.emit('toolresult', {
			id: request.id,
			name: request.name,
			content: execution.content,
			isError: execution.isError,
			durationMs: execution.durationMs,
			nested: true,
			turnId,
			stepId,
			...(parentId ? { parentId } : {}),
		})

		if (execution.isError) throw new Error(execution.content)
		return execution.value === undefined ? execution.content : execution.value
	}

	private requestApproval(request: ApprovalRequest, signal: AbortSignal): Promise<boolean> {
		const approve = this.approve
		if (!approve) return Promise.resolve(true)

		this.pendingApproval = request
		this.commit()
		this.emit('approval', request)

		return new Promise<boolean>((resolve, reject) => {
			if (signal.aborted) {
				reject(abortError())
				return
			}
			const onAbort = () => {
				signal.removeEventListener('abort', onAbort)
				reject(abortError())
			}
			signal.addEventListener('abort', onAbort, { once: true })
			approve(request).then(
				(approved) => {
					signal.removeEventListener('abort', onAbort)
					resolve(approved)
				},
				(error: unknown) => {
					signal.removeEventListener('abort', onAbort)
					reject(error instanceof Error ? error : new Error(String(error)))
				}
			)
		}).finally(() => {
			if (this.pendingApproval === request) {
				this.pendingApproval = null
				this.commit()
				this.emit('approval', null)
			}
		})
	}

	private async compressIfNeeded(signal: AbortSignal): Promise<void> {
		if (!this.shouldCompress()) return

		this.setActivity({ type: 'compressing' })
		// 判定已按「系统提示词 + 历史」，这里直接 force，避免再按消息单独复判
		const result = await this.applyCompression({ force: true }, signal)
		if (result.changed) {
			this.stepCompression = {
				id: uid('cmp'),
				beforeTokens: result.beforeTokens,
				afterTokens: result.afterTokens,
				summary: result.summary ?? '',
				archived: result.archived,
				...(result.usage ? { usage: result.usage } : {}),
			}
		}
		if (result.warning) this.setActivity({ type: 'warning', message: result.warning })
	}

	/** 自动压缩的触发判断：系统提示词与历史消息的总占用超过阈值 */
	private shouldCompress(): boolean {
		const limit = this.model.capabilities.contextWindow * this.compressionThreshold
		return this.estimatedContextTokens() > limit
	}

	private estimatedContextTokens(): number {
		return this.promptTokens + estimateTokens(this.messages)
	}

	/** 执行一次压缩并落库；自动与手动压缩共用 */
	private async applyCompression(
		options: { force?: boolean; keepRecentTurns?: number },
		signal?: AbortSignal
	): Promise<CompressResult> {
		// 手动默认与自动同口径：总占用超阈值才执行；显式 force 才跳过
		const force = options.force === true || this.shouldCompress()
		const outcome = await compressHistory(this.messages, {
			llm: this.llm,
			contextWindow: this.model.capabilities.contextWindow,
			threshold: this.compressionThreshold,
			keepRecentTurns: options.keepRecentTurns ?? this.keepRecentTurns,
			...(force ? { force: true } : {}),
			...(signal ? { signal } : {}),
		})
		if (outcome.usage) this.addUsage(outcome.usage)

		const result: CompressResult = {
			changed: outcome.changed,
			beforeTokens: outcome.beforeTokens,
			afterTokens: outcome.afterTokens,
			droppedMessages: outcome.droppedMessages,
			archived: outcome.archived,
			...(outcome.summary ? { summary: outcome.summary } : {}),
			...(outcome.usage ? { usage: outcome.usage } : {}),
			...(outcome.warning ? { warning: outcome.warning } : {}),
		}
		if (outcome.changed) {
			this.messages = outcome.messages
			this.commit()
			this.emit('compression', {
				...(this.activeStep ? { turnId: this.activeStep.turnId } : {}),
				beforeTokens: result.beforeTokens,
				afterTokens: result.afterTokens,
				archivedCount: result.archived.length,
				...(result.usage ? { usage: result.usage } : {}),
			})
		}
		return result
	}

	private async buildPrompt(): Promise<ComposedPrompt> {
		const base =
			typeof this.systemPrompt === 'function'
				? this.systemPrompt()
				: (this.systemPrompt ?? DEFAULT_SYSTEM_PROMPT)

		const contexts: PromptSection[] = []
		for (const source of this.contexts ?? []) {
			const value = await this.runContext(source.provide)
			if (value) contexts.push({ label: source.label, text: value })
		}
		for (const plugin of this.pluginContexts) {
			const value = await this.runContext(plugin.run)
			if (value) contexts.push({ label: plugin.label, text: value })
		}

		const prompt = composeSystemPrompt({
			base,
			plugins: this.pluginPrompts,
			codeSdk: this.codeSdk,
			contexts,
		})
		this.promptTokens = estimateTextTokens(prompt.text)
		this.lastPrompt = prompt
		this.environmentCache = null
		return prompt
	}

	private async runContext(
		run: () => string | null | Promise<string | null>
	): Promise<string | null> {
		try {
			return await run()
		} catch (error) {
			this.setActivity({
				type: 'warning',
				message: `Context callback failed: ${errorMessage(error)}`,
			})
			return null
		}
	}

	private appendToolMessage(execution: ToolCallExecution): void {
		this.messages.push({
			id: uid('msg'),
			role: 'tool',
			toolCallId: execution.id,
			content: execution.content,
			...(execution.isError ? { isError: true } : {}),
			createdAt: Date.now(),
		})
	}

	/** 为没有结果的 tool_calls 补齐 isError 结果，避免历史出现悬空调用 */
	private backfillToolResults(
		calls: ToolCall[],
		content: string,
		nested: boolean,
		turnId: string,
		stepId: string
	): void {
		if (calls.length === 0) return
		for (const call of calls) {
			this.messages.push({
				id: uid('msg'),
				role: 'tool',
				toolCallId: call.id,
				content,
				isError: true,
				createdAt: Date.now(),
			})
		}
		this.commit()
		for (const call of calls) {
			this.traceRecorder.finishTool({
				turnId,
				stepId,
				id: call.id,
				name: call.name,
				content,
				isError: true,
			})
			this.emit('toolresult', {
				id: call.id,
				name: call.name,
				content,
				isError: true,
				durationMs: 0,
				nested,
				turnId,
				stepId,
			})
		}
	}

	private toAssistantMessage(
		response: ChatResponse,
		id: string
	): Extract<AgentMessage, { role: 'assistant' }> {
		const message = response.message
		return {
			id,
			role: 'assistant',
			content: message.content,
			...(message.toolCalls && message.toolCalls.length > 0
				? { toolCalls: message.toolCalls }
				: {}),
			...(message.reasoning ? { reasoning: message.reasoning } : {}),
			createdAt: Date.now(),
		}
	}

	private finishTurn(stopReason: TurnStopReason, message: string): TurnResult {
		const result: TurnResult = { stopReason, message }
		this.lastTurn = result
		return result
	}

	/** 本轮最后一条 assistant 文本；`userMessageId` 之后才属于本轮 */
	private lastAssistantText(userMessageId: string): string {
		const start = this.messages.findIndex((message) => message.id === userMessageId)
		if (start < 0) return ''
		for (let index = this.messages.length - 1; index >= start; index -= 1) {
			const message = this.messages[index]
			if (message.role === 'assistant') return message.content ?? ''
		}
		return ''
	}

	/** 把已生成但未完成的半截回答落库：中止或流式中途失败时调用 */
	private captureInterruptedDraft(): void {
		const draft = this.streaming
		if (!draft || draft.text.trim() === '') return
		this.messages.push({
			id: draft.messageId,
			role: 'assistant',
			content: draft.text,
			...(draft.reasoning ? { reasoning: draft.reasoning } : {}),
			interrupted: true,
			createdAt: Date.now(),
		})
		this.streaming = null
	}

	private hasToolHistory(messages: readonly AgentMessage[] = this.messages): boolean {
		return messages.some(
			(message) => message.role === 'assistant' && (message.toolCalls?.length ?? 0) > 0
		)
	}

	private hasImageHistory(messages: readonly AgentMessage[] = this.messages): boolean {
		return messages.some(
			(message) =>
				message.role === 'user' &&
				typeof message.content !== 'string' &&
				message.content.some((part) => part.type === 'image')
		)
	}

	/** 能力位是否能接上当前历史；供宿主在应用设置前预检 */
	canUseCapabilities(capabilities: ModelCapabilities | undefined): boolean {
		if (!capabilities) return false
		const usesTools =
			this.presentation === 'code' || this.registry.size > 0 || this.hasToolHistory()
		if (usesTools && !capabilities.tools) return false
		if (!capabilities.vision && this.hasImageHistory()) return false
		return true
	}

	/** 校验能力位与当前会话兼容，不合法时抛错 */
	private assertCapabilitiesUsable(
		capabilities: ModelCapabilities | undefined
	): asserts capabilities is ModelCapabilities {
		if (!capabilities) {
			throw new AgentError('LLM capabilities are required')
		}
		if (this.canUseCapabilities(capabilities)) return
		if (this.hasImageHistory()) {
			throw new AgentError(
				'New LLM must support vision for this conversation; clear the chat before disabling vision'
			)
		}
		throw new AgentError('New LLM must support tools for this conversation')
	}

	private lastUserMessageIndex(): number {
		for (let index = this.messages.length - 1; index >= 0; index -= 1) {
			if (this.messages[index].role === 'user') return index
		}
		return -1
	}

	private clearTurnState(): void {
		this.lastTurn = null
		this.error = null
		this.streaming = null
		this.activity = null
		this.pendingApproval = null
		this.stepCompression = undefined
		this.traceRecorder.clear()
	}

	private addUsage(usage: Usage): void {
		this.usage = mergeUsage(this.usage, usage)
	}

	private projectWireTools(): ToolSchema[] {
		try {
			return nativeToolSchemas(this.registry).filter((schema) =>
				this.modelFacingTools.has(schema.name)
			)
		} catch (error) {
			throw new AgentError(`Cannot project tool schemas: ${errorMessage(error)}`)
		}
	}

	private bindRetry(): () => void {
		return this.llm.onRetry((info) => {
			this.setActivity({
				type: 'retrying',
				attempt: info.attempt,
				maxAttempts: info.maxAttempts,
			})
		})
	}

	private setActivity(activity: AgentActivity | null): void {
		this.activity = activity
		this.commit()
		if (activity) this.emit('activity', activity)
	}

	/** 文本与思考增量按 16ms 合并提交；`stream` 事件仍逐条派发 */
	private commitStreaming(): void {
		const elapsed = Date.now() - this.lastCommitAt
		if (elapsed >= STREAM_COMMIT_INTERVAL_MS) {
			this.commit()
			return
		}
		if (this.streamCommitTimer !== undefined) return
		this.streamCommitTimer = setTimeout(() => {
			this.streamCommitTimer = undefined
			this.commit()
		}, STREAM_COMMIT_INTERVAL_MS - elapsed)
	}

	private commit(): void {
		if (this.streamCommitTimer !== undefined) {
			clearTimeout(this.streamCommitTimer)
			this.streamCommitTimer = undefined
		}
		this.lastCommitAt = Date.now()
		this.currentSnapshot = this.buildSnapshot()
		const snapshot = this.currentSnapshot
		for (const listener of [...this.snapshotListeners]) {
			suppress(() => listener(snapshot))
		}
		this.emit('change', snapshot)
	}

	private buildSnapshot(): AgentSnapshot {
		return createSnapshot({
			status: this.status,
			messages: this.messages,
			streaming: this.streaming,
			activity: this.activity,
			pendingApproval: this.pendingApproval,
			usage: this.usage,
			context: this.buildContextUsage(),
			lastTurn: this.lastTurn,
			model: this.model,
			environment: this.environment,
			error: this.error,
		})
	}

	private toolInfo(name: string): AgentToolInfo {
		const definition = this.registry.get(name)!
		let description = ''
		let readOnly = false
		let destructive = false
		try {
			description = typeof definition.description === 'string' ? definition.description : ''
			readOnly = definition.readOnly === true
			destructive = definition.destructive === true
		} catch {
			// 展示字段异常不应阻断 Agent 构造；执行路径仍按原逻辑报错
		}
		return {
			name,
			description,
			readOnly,
			destructive,
			approval: destructive && Boolean(this.approve),
			modelFacing: this.modelFacingTools.has(name),
			codeCallable: this.presentation === 'code' && !this.wireOnlyTools.has(name),
		}
	}

	private buildEnvironment(): AgentEnvironment {
		const tools: AgentToolInfo[] = this.registry.names().map((name) => this.toolInfo(name))

		const code: AgentCodeInfo | null =
			this.presentation === 'code' && this.codeRuntime
				? {
						language: this.codeRuntime.language,
						isolation: this.codeRuntime.isolation,
						retainsState: this.codeRuntime.retainsState,
						constraints: this.codeRuntime.constraints ?? null,
						bindings: [
							...this.registry
								.names()
								.filter((name) => !this.wireOnlyTools.has(name))
								.map((name) => `tools.${name}`),
							...this.codeApis.names(),
						].sort(),
						namespaces: ['tools', ...this.codeApis.rootNames()],
					}
				: null

		const prompt = this.lastPrompt
		return Object.freeze({
			presentation: this.presentation,
			tools: Object.freeze(tools.map((tool) => Object.freeze({ ...tool }))),
			code: code
				? Object.freeze({
						...code,
						bindings: Object.freeze([...code.bindings]),
						namespaces: Object.freeze([...code.namespaces]),
						constraints: code.constraints
							? Object.freeze({
									...code.constraints,
									...(code.constraints.limits
										? { limits: Object.freeze({ ...code.constraints.limits }) }
										: {}),
								})
							: null,
					})
				: null,
			plugins: Object.freeze(
				this.plugins.map((plugin) =>
					Object.freeze({
						name: plugin.name,
						systemPrompt: Boolean(plugin.systemPrompt),
						tools: Object.freeze(Object.keys(plugin.tools ?? {})),
						context: Boolean(plugin.context),
					})
				)
			),
			contexts: Object.freeze([
				...(this.contexts ?? []).map((source) => source.label),
				...this.pluginContexts.map((source) => source.label),
			]),
			visualContexts: Object.freeze(
				this.visualContexts.map((source) => source.label)
			),
			runtime: Object.freeze({
				maxStepsPerTurn: this.maxStepsPerTurn,
				stream: this.streamEnabled,
				compression: Object.freeze({
					threshold: this.compressionThreshold,
					keepRecentTurns: this.keepRecentTurns,
				}),
			}),
			prompt,
		})
	}

	private buildContextUsage(): ContextUsage {
		const contextWindow = this.model.capabilities.contextWindow
		const byRole = estimateTokensByRole(this.messages)
		byRole.system += this.promptTokens
		const estimatedTokens = byRole.system + byRole.user + byRole.assistant + byRole.tool
		return {
			estimatedTokens,
			contextWindow,
			ratio: contextWindow > 0 ? estimatedTokens / contextWindow : 0,
			threshold: this.compressionThreshold,
			turns: countTurns(this.messages),
			compressible: canCompress(this.messages, this.keepRecentTurns),
			byRole,
		}
	}

	private emit<K extends AgentEventType>(type: K, payload: AgentEventMap[K]): void {
		const listeners = this.eventListeners.get(type)
		if (!listeners) return
		for (const listener of [...listeners]) {
			suppress(() => {
				;(listener as (value: AgentEventMap[K]) => void)(payload)
			})
		}
	}

	private ensureUsable(): void {
		if (this.disposed) throw new AgentDisposedError()
	}

	private ensureIdle(message?: string): void {
		this.ensureUsable()
		if (this.status === 'running' || this.compressing) throw new AgentBusyError(message)
	}

	private assertKeepRecentTurns(value: number): void {
		if (!Number.isInteger(value) || value <= 0) {
			throw new AgentError('compression.keepRecentTurns must be a positive integer')
		}
	}
}
