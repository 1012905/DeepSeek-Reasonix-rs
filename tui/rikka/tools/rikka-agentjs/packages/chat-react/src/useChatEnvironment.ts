/**
 * 订阅会话组级运行环境
 */
import type { AgentEnvironment } from '@rikka-agentjs/agent'
import type { ChatEnvironmentSource } from '@rikka-agentjs/chat-core'
import { useSyncExternalStore } from 'react'

export function useChatEnvironment(source: ChatEnvironmentSource): AgentEnvironment | null {
	return useSyncExternalStore(source.subscribe, source.getSnapshot, source.getSnapshot)
}
