import {
	Agent,
	type AgentMessage,
	type LLMConfig,
	type ModelCapabilities,
	type Usage,
} from '@rikka-agentjs/agent'
import {
	ChatSession,
	ChatWorkspaceStore,
	MemoryChatStorage,
	createIndexedDBChatStorage,
	settingsToCapabilities,
} from '@rikka-agentjs/chat-core'
import type { ChatSettings, ChatStorage } from '@rikka-agentjs/chat-core'

import { SEED_MESSAGES } from './messages'
import { demoFetch } from './transport'

const DEMO_BASE_URL = 'https://demo.rikka.local/v1'
const DEMO_MODEL = 'demo-model'

const DEMO_CAPABILITIES: ModelCapabilities = {
	tools: true,
	streaming: true,
	reasoning: true,
	namedToolChoice: true,
	contextWindow: 8192,
	vision: true,
	replayReasoning: false,
}

const DEMO_LLM: LLMConfig = {
	baseURL: DEMO_BASE_URL,
	model: DEMO_MODEL,
	customFetch: demoFetch,
	capabilities: DEMO_CAPABILITIES,
	retry: { maxRetries: 0 },
}

/** 只在内存里保留真实密钥，刷新页面即失效 */
let apiKey: string | undefined

/** 与 LLM 的地址归一规则一致：去首尾空白与尾部斜杠 */
function normalizeBaseURL(value: string): string {
	return value.trim().replace(/\/+$/, '')
}

function isDemoEndpoint(baseURL: string): boolean {
	return normalizeBaseURL(baseURL) === DEMO_BASE_URL
}

function demoLLM(settings: ChatSettings | null): LLMConfig {
	if (!settings) return DEMO_LLM
	const baseURL = settings.baseURL.trim() || DEMO_BASE_URL
	const model = settings.model.trim() || DEMO_MODEL
	const capabilities = settingsToCapabilities(settings)
	if (isDemoEndpoint(baseURL)) return { ...DEMO_LLM, baseURL, model, capabilities }
	return {
		baseURL,
		model,
		capabilities,
		...(apiKey ? { apiKey } : {}),
	}
}

export function createDemoSession(
	initialMessages: readonly AgentMessage[] = [],
	settings: ChatSettings | null = null,
	usage?: Usage
): ChatSession {
	const agent = new Agent({ llm: demoLLM(settings), stream: true })
	if (initialMessages.length > 0 || usage) {
		agent.replaceMessages([...initialMessages], usage ? { usage } : {})
	}

	return new ChatSession({
		agent,
		// 留在演示地址时继续走本地 SSE；换到其他地址后按 OpenAI 兼容接口真实请求
		buildLLM: (settings, key) => {
			const capabilities = settingsToCapabilities(settings)
			const model = settings.model.trim()
			if (isDemoEndpoint(settings.baseURL)) {
				return { ...DEMO_LLM, model, capabilities }
			}
			return {
				baseURL: settings.baseURL.trim(),
				model,
				capabilities,
				...(key ? { apiKey: key } : {}),
			}
		},
		getApiKey: () => apiKey,
		onApiKeyChange: (key) => {
			apiKey = key
		},
	})
}

/** IndexedDB 可用时落盘；不可用时退回内存，演示不写 localStorage */
function demoStorage(): ChatStorage {
	try {
		return createIndexedDBChatStorage()
	} catch {
		return new MemoryChatStorage()
	}
}

/** 只有首个会话带种子对话，新建会话保持空白；记录存在时以记录为准 */
export function createDemoWorkspace(): ChatWorkspaceStore {
	let seeded = false
	const workspace = new ChatWorkspaceStore({
		storage: demoStorage(),
		onStorageError: (error) => console.warn('Cannot persist demo chat', error),
		createSession: (input) => {
			const messages = input.messages ?? (seeded ? [] : SEED_MESSAGES)
			seeded = true
			return createDemoSession(messages, input.settings ?? null, input.usage)
		},
	})
	return workspace
}

export const demoWorkspace = createDemoWorkspace()

if (typeof window !== 'undefined') {
	window.addEventListener('pagehide', () => {
		void demoWorkspace.flush()
	})
}
