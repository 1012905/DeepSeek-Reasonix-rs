/**
 * 测试专用：真实 Agent + 假 fetch、挂载与 DOM 操作
 */
import {
	Agent,
	type AgentConfig,
	type AgentMessage,
	type ModelCapabilities,
} from '@rikka-agentjs/agent'
import {
	type ChatReasoningOption,
	ChatSession,
	type ChatWorkspaceCreateInput,
	ChatWorkspaceStore,
} from '@rikka-agentjs/chat-core'
import { type ReactElement, act } from 'react'
import { createRoot } from 'react-dom/client'

import type { CatalogStorage } from './modelCatalog'

;(globalThis as any).IS_REACT_ACT_ENVIRONMENT = true

export const CAPABILITIES: ModelCapabilities = {
	tools: true,
	streaming: true,
	reasoning: true,
	namedToolChoice: true,
	contextWindow: 8192,
	vision: true,
}

export interface SessionHarness {
	agent: Agent
	session: ChatSession
	bodies: Record<string, any>[]
	/** 修改后续响应状态码，用于构造错误 */
	respondWith: (status: number) => void
	/** 放行 hold 模式下挂起的请求 */
	release: () => void
}

export interface ChatSessionHarnessOptions {
	replies?: string[]
	capabilities?: Partial<ModelCapabilities>
	initialMessages?: AgentMessage[]
	tools?: AgentConfig['tools']
	presentation?: AgentConfig['presentation']
	codeRuntime?: AgentConfig['codeRuntime']
	apiKey?: string
	reasoningOptions?: readonly ChatReasoningOption[]
	getApiKey?: () => string | undefined
	/** 请求挂起，直到 release */
	hold?: boolean
}

function parseBody(init?: RequestInit): Record<string, any> {
	const raw = init?.body
	if (typeof raw !== 'string') return {}
	try {
		return JSON.parse(raw) as Record<string, any>
	} catch {
		return {}
	}
}

export function createSession(options: ChatSessionHarnessOptions = {}): SessionHarness {
	const bodies: Record<string, any>[] = []
	const replies = options.replies ?? ['reply']
	let index = 0
	let status = 200
	let releaseHold: () => void = () => {}
	const hold = options.hold
		? new Promise<void>((resolve) => {
				releaseHold = resolve
			})
		: null

	const fetchMock = async (_input: RequestInfo | URL, init?: RequestInit) => {
		bodies.push(parseBody(init))
		if (hold) await hold
		if (status !== 200) {
			return new Response(JSON.stringify({ error: { message: 'boom' } }), {
				status,
				headers: { 'Content-Type': 'application/json' },
			})
		}
		const reply = replies[Math.min(index, replies.length - 1)]
		index += 1
		return new Response(
			JSON.stringify({
				choices: [{ finish_reason: 'stop', message: { content: reply } }],
				usage: { prompt_tokens: 3, completion_tokens: 2, total_tokens: 5 },
			}),
			{ status: 200, headers: { 'Content-Type': 'application/json' } }
		)
	}

	const agent = new Agent({
		llm: {
			baseURL: 'https://api.test/v1',
			model: 'test-model',
			...(options.apiKey ? { apiKey: options.apiKey } : {}),
			customFetch: fetchMock as typeof fetch,
			capabilities: { ...CAPABILITIES, ...options.capabilities },
			retry: { maxRetries: 0, baseDelayMs: 1, maxDelayMs: 2 },
		},
		stream: false,
		...(options.initialMessages ? { initialMessages: options.initialMessages } : {}),
		...(options.tools ? { tools: options.tools } : {}),
		...(options.presentation ? { presentation: options.presentation } : {}),
		...(options.codeRuntime ? { codeRuntime: options.codeRuntime } : {}),
	})

	const session = new ChatSession({
		agent,
		readAttachment: async (file) => ({
			id: `img_${file.name}`,
			name: file.name,
			url: 'data:image/png;base64,AAAA',
			mimeType: file.type,
			size: file.size,
		}),
		...(options.reasoningOptions ? { reasoningOptions: options.reasoningOptions } : {}),
		...(options.getApiKey ? { getApiKey: options.getApiKey } : {}),
	})

	return {
		agent,
		session,
		bodies,
		respondWith: (next) => {
			status = next
		},
		release: () => {
			releaseHold()
		},
	}
}

export interface WorkspaceHarness {
	workspace: ChatWorkspaceStore
	sessions: SessionHarness[]
}

/** 测试专用：带假 Agent 的会话组，sessions 与创建顺序一致 */
export function createWorkspace(
	options: ChatSessionHarnessOptions & { initial?: number; seedFirst?: AgentMessage[] } = {}
): WorkspaceHarness {
	const { initial = 0, seedFirst, ...sessionOptions } = options
	const sessions: SessionHarness[] = []
	const workspace = new ChatWorkspaceStore({
		createSession: (input: ChatWorkspaceCreateInput) => {
			const harness = createSession({
				...sessionOptions,
				...(input.messages ? { initialMessages: [...input.messages] } : {}),
			})
			sessions.push(harness)
			return harness.session
		},
	})
	for (let index = 0; index < initial; index += 1) {
		workspace.create(index === 0 && seedFirst ? { messages: seedFirst } : {})
	}
	return { workspace, sessions }
}

export async function mount(node: ReactElement) {
	const container = document.createElement('div')
	document.body.append(container)
	const root = createRoot(container)
	await act(async () => {
		root.render(node)
	})
	return {
		container,
		root,
		unmount: async () => {
			await act(async () => {
				root.unmount()
			})
			container.remove()
		},
	}
}

/** 刷新一轮微任务，让请求与状态提交落地 */
export async function flush(times = 2): Promise<void> {
	for (let i = 0; i < times; i += 1) {
		await act(async () => {
			await Promise.resolve()
		})
	}
}

/** 测试专用：内存版目录存储，避免用例之间互相污染 */
export function memoryStorage(): CatalogStorage {
	const values = new Map<string, string>()
	return {
		getItem: (key) => values.get(key) ?? null,
		setItem: (key, value) => {
			values.set(key, value)
		},
	}
}

export function button(container: ParentNode, text: string): HTMLButtonElement {
	const target = Array.from(container.querySelectorAll('button')).find(
		(node) => node.textContent?.trim() === text
	)
	if (!target) throw new Error(`button not found: ${text}`)
	return target as HTMLButtonElement
}

export function textarea(container: ParentNode): HTMLTextAreaElement {
	const node = container.querySelector('textarea')
	if (!node) throw new Error('textarea not found')
	return node as HTMLTextAreaElement
}

export function sessionButton(container: ParentNode, id: string): HTMLButtonElement {
	const node = container.querySelector(`button[data-session-id="${id}"]`)
	if (!node) throw new Error(`session button not found: ${id}`)
	return node as HTMLButtonElement
}

function setValue(node: HTMLInputElement | HTMLTextAreaElement, value: string): void {
	const prototype =
		node instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype
	Object.getOwnPropertyDescriptor(prototype, 'value')?.set?.call(node, value)
	node.dispatchEvent(new Event('input', { bubbles: true }))
}

export function type(node: HTMLInputElement | HTMLTextAreaElement, value: string): void {
	setValue(node, value)
}

export function select(node: HTMLSelectElement, value: string): void {
	node.value = value
	node.dispatchEvent(new Event('change', { bubbles: true }))
}

export async function click(node: HTMLElement): Promise<void> {
	await act(async () => {
		node.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true }))
	})
}

export async function rightClick(node: HTMLElement): Promise<void> {
	await act(async () => {
		node.dispatchEvent(
			new MouseEvent('contextmenu', {
				bubbles: true,
				cancelable: true,
				clientX: 12,
				clientY: 24,
			})
		)
	})
}

export async function pressEnter(node: HTMLTextAreaElement): Promise<void> {
	await act(async () => {
		node.dispatchEvent(
			new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true })
		)
	})
}
