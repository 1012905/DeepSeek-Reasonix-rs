/**
 * headless 会话控制器：把 Agent 快照投影成可渲染状态，并托管输入草稿与设置草稿
 */
import type { Agent, AgentMessage, CompressResult, TurnResult, Usage } from '@rikka-agentjs/agent'

import { applyStreaming, messageImages, messageText, projectBaseItems } from './items'
import {
	DEFAULT_REASONING_OPTIONS,
	normalizeBaseURL,
	sameCapabilities,
	settingsFromModel,
	settingsToCapabilities,
	settingsToGeneration,
	settingsToLLM,
	settingsView,
	transportChanged,
	validateSettings,
} from './settings'
import type {
	ChatAttachment,
	ChatItem,
	ChatNotice,
	ChatSettings,
	ChatSettingsInput,
	ChatSessionOptions,
	ChatSnapshot,
} from './types'

const DEFAULT_MAX_ATTACHMENTS = 4
const DEFAULT_MAX_ATTACHMENT_BYTES = 8 * 1024 * 1024

let counter = 0

function uid(prefix: string): string {
	counter += 1
	return `${prefix}_${counter.toString(36)}${Math.random().toString(36).slice(2, 6)}`
}

function describe(error: unknown): string {
	return error instanceof Error ? error.message : String(error)
}

/** 从图片 part 的 URL 还原附件；data URL 带回 mime，远程地址留空 */
function attachmentFromURL(url: string): ChatAttachment {
	const mimeType = url.startsWith('data:') ? /^data:([^;,]+)/.exec(url)?.[1] ?? '' : ''
	return { id: uid('img'), name: '', url, mimeType, size: 0 }
}

/** 默认读取方式：转 data URL，可直接作为 image part 发送 */
export function readFileAsAttachment(file: File): Promise<ChatAttachment> {
	return new Promise((resolve, reject) => {
		const reader = new FileReader()
		reader.onload = () => {
			const url = typeof reader.result === 'string' ? reader.result : ''
			if (!url) {
				reject(new Error(`Cannot read ${file.name}`))
				return
			}
			resolve({
				id: uid('img'),
				name: file.name,
				url,
				mimeType: file.type,
				size: file.size,
			})
		}
		reader.onerror = () => reject(reader.error ?? new Error(`Cannot read ${file.name}`))
		reader.readAsDataURL(file)
	})
}

export class ChatSession {
	readonly agent: Agent
	private readonly options: ChatSessionOptions
	private readonly listeners = new Set<(snapshot: ChatSnapshot) => void>()
	private readonly unsubscribeAgent: () => void
	private text = ''
	private attachments: ChatAttachment[] = []
	/** 非空表示用户已改动设置，快照改用草稿而不是模型 */
	private draftSettings: ChatSettings | null = null
	private notice: ChatNotice | null = null
	private pending = false
	private cache: ChatSnapshot | null = null
	private baseItems: ChatItem[] | null = null
	private baseItemsKey: {
		messages: readonly AgentMessage[]
		length: number
		lastId: string | undefined
	} | null = null
	private disposed = false

	constructor(options: ChatSessionOptions) {
		this.agent = options.agent
		this.options = options
		this.unsubscribeAgent = options.agent.subscribe(() => this.invalidate())
	}

	get snapshot(): ChatSnapshot {
		return (this.cache ??= this.build())
	}

	/** 运行中或本地动作中；不构建完整快照 */
	get busy(): boolean {
		return this.agent.snapshot.status === 'running' || this.pending
	}

	subscribe(listener: (snapshot: ChatSnapshot) => void): () => void {
		this.listeners.add(listener)
		return () => {
			this.listeners.delete(listener)
		}
	}

	setDraft(text: string): void {
		if (text === this.text) return
		this.text = text
		this.invalidate()
	}

	clearDraft(): void {
		if (this.text === '' && this.attachments.length === 0) return
		this.text = ''
		this.attachments = []
		this.invalidate()
	}

	/** 追加图片附件，返回实际加入的数量；超限与非图片文件被拒 */
	async addImages(files: readonly File[]): Promise<number> {
		const limit = this.options.maxAttachments ?? DEFAULT_MAX_ATTACHMENTS
		const maxBytes = this.options.maxAttachmentBytes ?? DEFAULT_MAX_ATTACHMENT_BYTES
		const read = this.options.readAttachment ?? readFileAsAttachment
		let added = 0

		for (const file of files) {
			if (this.attachments.length >= limit) {
				this.notice = { code: 'attachment-rejected', reason: 'count' }
				this.invalidate()
				break
			}
			if (!file.type.startsWith('image/')) {
				this.notice = { code: 'attachment-rejected', reason: 'type', detail: file.name }
				this.invalidate()
				continue
			}
			if (file.size > maxBytes) {
				this.notice = { code: 'attachment-rejected', reason: 'size', detail: file.name }
				this.invalidate()
				continue
			}
			try {
				const attachment = await read(file)
				if (this.attachments.length >= limit) {
					this.notice = { code: 'attachment-rejected', reason: 'count' }
					this.invalidate()
					break
				}
				this.attachments = [...this.attachments, attachment]
				added += 1
				this.invalidate()
			} catch (error) {
				this.notice = { code: 'attachment-failed', detail: describe(error) }
				this.invalidate()
			}
		}

		return added
	}

	removeImage(id: string): void {
		const next = this.attachments.filter((attachment) => attachment.id !== id)
		if (next.length === this.attachments.length) return
		this.attachments = next
		this.invalidate()
	}

	/** 发送草稿；预检查未通过时返回 null，失败后草稿回填 */
	async submit(): Promise<TurnResult | null> {
		if (!this.snapshot.canSubmit) return null
		const text = this.text.trim()
		const images = this.attachments
		this.text = ''
		this.attachments = []
		this.notice = null
		this.invalidate()
		return this.dispatch(text, images, true)
	}

	/** 中止当前轮次 */
	stop(): void {
		this.agent.stop()
	}

	/** 丢弃最后一轮回复后重跑；也用于错误重试 */
	async regenerate(): Promise<TurnResult | null> {
		if (this.snapshot.busy) return null
		this.notice = null
		const { messages, usage } = this.agent.snapshot
		try {
			const result = await this.agent.regenerate()
			if (result.stopReason === 'error') this.restoreHistory(messages, usage)
			return result
		} catch (error) {
			this.restoreHistory(messages, usage)
			this.notice = { code: 'action-failed', detail: describe(error) }
			this.invalidate()
			return null
		}
	}

	/** 把指定用户消息的文本与图片回填草稿，用于编辑后重发 */
	restoreDraft(messageId: string): boolean {
		const message = this.agent.snapshot.messages.find((item) => item.id === messageId)
		if (!message || message.role !== 'user') return false
		this.text = messageText(message.content)
		this.attachments = messageImages(message.content).map(attachmentFromURL)
		this.invalidate()
		return true
	}

	/** 截断到该消息并重发新内容；草稿里的图片一并带上 */
	async editAndResend(messageId: string, text: string): Promise<TurnResult | null> {
		if (this.snapshot.busy) return null
		const next = text.trim()
		if (next === '') return null
		const { messages, usage } = this.agent.snapshot
		try {
			this.agent.rewind(messageId)
		} catch (error) {
			this.notice = { code: 'action-failed', detail: describe(error) }
			this.invalidate()
			return null
		}
		const images = this.attachments
		this.text = ''
		this.attachments = []
		this.notice = null
		this.invalidate()
		const result = await this.dispatch(next, images, true)
		if (!result || result.stopReason === 'error') {
			this.restoreHistory(messages, usage)
			// 回到原对话后保留这次编辑，用户可直接重试
			this.text = next
			this.attachments = [...images]
			this.invalidate()
		}
		return result
	}

	/** 热切换思考档位，空串表示不下发 */
	setReasoning(reasoning: string): void {
		if (this.snapshot.busy) return
		try {
			this.agent.setReasoning(reasoning)
		} catch (error) {
			this.notice = { code: 'action-failed', detail: describe(error) }
			this.invalidate()
		}
	}

	/** 手动压缩，忽略阈值；没有可压缩轮次时给出提示 */
	async compress(): Promise<CompressResult | null> {
		if (this.snapshot.busy) return null
		this.pending = true
		this.notice = null
		this.invalidate()
		try {
			const result = await this.agent.compress({ force: true })
			this.notice = result.changed ? null : { code: 'compress-empty' }
			return result
		} catch (error) {
			this.notice = { code: 'action-failed', detail: describe(error) }
			return null
		} finally {
			this.pending = false
			this.invalidate()
		}
	}

	reset(): void {
		if (this.snapshot.busy) return
		this.agent.reset()
		this.text = ''
		this.attachments = []
		this.draftSettings = null
		this.notice = null
		this.invalidate()
	}

	updateSettings(patch: Partial<ChatSettings>): void {
		const base = this.draftSettings ?? settingsFromModel(this.agent.snapshot.model)
		const next = { ...base, ...patch }
		this.draftSettings = next
		if (this.notice?.code === 'invalid-settings' && validateSettings(next) === null) {
			this.notice = null
		}
		this.invalidate()
	}

	resetSettings(): void {
		const hadDraft = this.draftSettings !== null
		const hadIssue = this.notice?.code === 'invalid-settings'
		if (!hadDraft && !hadIssue) return
		this.draftSettings = null
		if (hadIssue) this.notice = null
		this.invalidate()
	}

	/** 预检设置能否应用到当前会话；不改变任何状态 */
	canApplySettings(input: ChatSettingsInput = {}): boolean {
		const settings: ChatSettings = {
			...(this.draftSettings ?? settingsFromModel(this.agent.snapshot.model)),
			...input,
		}
		if (validateSettings(settings)) return false
		return this.agent.canUseCapabilities(settingsToCapabilities(settings))
	}

	/**
	 * 应用设置草稿
	 *
	 * `apiKey` 传 `null` 表示明确不使用密钥，`undefined` 表示沿用当前密钥
	 *
	 * 默认构建器下，同一接口地址内的模型、能力位与密钥原地更新，保留宿主 transport；
	 * 换接口地址或宿主提供 `buildLLM` 时才重建 LLM
	 */
	applySettings(input: ChatSettingsInput = {}): boolean {
		const { apiKey, ...patch } = input
		const clearKey = apiKey === null
		const key = clearKey ? undefined : apiKey?.trim() || undefined
		const settings: ChatSettings = {
			...(this.draftSettings ?? settingsFromModel(this.agent.snapshot.model)),
			...patch,
		}
		const issue = validateSettings(settings)
		if (issue) {
			this.notice = { code: 'invalid-settings', field: issue.field, reason: issue.code }
			this.invalidate()
			return false
		}

		try {
			const model = this.agent.snapshot.model
			const capabilities = settingsToCapabilities(settings)
			const rebuild =
				!model ||
				(this.options.buildLLM
					? Boolean(key) || clearKey || transportChanged(settings, model)
					: normalizeBaseURL(settings.baseURL) !== model.baseURL)
			if (rebuild) {
				this.agent.setLLM(this.buildConfig(settings, key, clearKey))
			} else if (
				model &&
				(clearKey ||
					key ||
					settings.model.trim() !== model.model ||
					!sameCapabilities(capabilities, model.capabilities))
			) {
				this.agent.updateLLM({
					model: settings.model.trim(),
					capabilities,
					...(clearKey ? { apiKey: '' } : key ? { apiKey: key } : {}),
				})
			}
			this.agent.setReasoning(settings.reasoning)
			this.agent.setGeneration(
				settingsToGeneration(settings, this.agent.snapshot.model?.generation)
			)
			if (key) this.options.onApiKeyChange?.(key)
			else if (clearKey) this.options.onApiKeyChange?.('')
			this.draftSettings = null
			this.notice = null
			this.invalidate()
			return true
		} catch (error) {
			this.notice = { code: 'action-failed', detail: describe(error) }
			this.invalidate()
			return false
		}
	}

	dismissNotice(): void {
		if (!this.notice) return
		this.notice = null
		this.invalidate()
	}

	dispose(): void {
		if (this.disposed) return
		this.disposed = true
		this.unsubscribeAgent()
		this.listeners.clear()
		this.cache = null
	}

	/** 重生成或编辑重发失败时回到请求前的历史与用量 */
	private restoreHistory(messages: readonly AgentMessage[], usage: Usage): void {
		this.agent.replaceMessages([...messages], { usage })
		this.invalidate()
	}

	private buildConfig(
		settings: ChatSettings,
		apiKey: string | undefined,
		clearKey: boolean
	): Parameters<Agent['setLLM']>[0] {
		const resolved = clearKey ? undefined : apiKey ?? this.options.getApiKey?.()
		if (this.options.buildLLM) return this.options.buildLLM(settings, resolved)
		return settingsToLLM(settings, resolved)
	}

	private async dispatch(
		text: string,
		images: readonly ChatAttachment[],
		restore: boolean
	): Promise<TurnResult | null> {
		try {
			return await this.agent.send(
				images.length > 0
					? {
							text,
							images: images.map(({ url, mimeType }) => ({ url, mimeType })),
						}
					: text
			)
		} catch (error) {
			if (restore) {
				this.text = text
				this.attachments = [...images]
			}
			this.notice = { code: 'action-failed', detail: describe(error) }
			this.invalidate()
			return null
		}
	}

	/** 已提交消息的投影按数组引用/长度/末条 id 缓存，流式帧只追加草稿 */
	private baseItemsFor(messages: readonly AgentMessage[]): ChatItem[] {
		const lastId = messages.at(-1)?.id
		const key = this.baseItemsKey
		if (
			this.baseItems &&
			key &&
			key.messages === messages &&
			key.length === messages.length &&
			key.lastId === lastId
		) {
			return this.baseItems
		}
		const items = projectBaseItems(messages)
		this.baseItems = items
		this.baseItemsKey = { messages, length: messages.length, lastId }
		return items
	}

	private build(): ChatSnapshot {
		const snapshot = this.agent.snapshot
		const settings: ChatSettings = this.draftSettings ?? settingsFromModel(snapshot.model)
		const view = settingsView(settings, snapshot.model)
		const vision = snapshot.model?.capabilities.vision ?? false
		const items = applyStreaming(
			this.baseItemsFor(snapshot.messages),
			snapshot.messages,
			snapshot.streaming
		)
		const busy = this.busy
		const hasUserMessage = snapshot.messages.some((message) => message.role === 'user')

		return {
			status: snapshot.status,
			busy,
			items,
			empty: items.length === 0,
			draft: { text: this.text, attachments: this.attachments },
			canSubmit: !busy && this.text.trim() !== '' && (this.attachments.length === 0 || vision),
			canStop: snapshot.status === 'running',
			canRegenerate: !busy && hasUserMessage,
			canCompress: !busy && snapshot.context.compressible,
			canClear: !busy && items.length > 0,
			canAttachImages: !busy && vision && this.attachments.length < this.maxAttachments,
			activity: snapshot.activity,
			context: snapshot.context,
			usage: snapshot.usage,
			model: snapshot.model,
			environment: snapshot.environment,
			error: snapshot.error,
			lastTurn: snapshot.lastTurn,
			settings: view,
			settingsDirty: this.draftSettings !== null,
			reasoningOptions: this.options.reasoningOptions ?? DEFAULT_REASONING_OPTIONS,
			notice: this.notice,
		}
	}

	private get maxAttachments(): number {
		return this.options.maxAttachments ?? DEFAULT_MAX_ATTACHMENTS
	}

	private invalidate(): void {
		if (this.disposed) return
		this.cache = null
		if (this.listeners.size === 0) return
		const snapshot = this.snapshot
		for (const listener of [...this.listeners]) {
			try {
				listener(snapshot)
			} catch {
				// 宿主回调异常不打断会话状态推进
			}
		}
	}
}
