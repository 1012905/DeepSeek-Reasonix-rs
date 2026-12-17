/**
 * 设置面板的订阅契约：可以来自单个 ChatSession，也可以来自会话组
 */
import type {
	ChatNotice,
	ChatReasoningOption,
	ChatSettingsInput,
	ChatSettingsView,
} from '@rikka-agentjs/chat-core'
import { useCallback, useSyncExternalStore } from 'react'

export interface ChatSettingsTargetSnapshot {
	settings: ChatSettingsView
	/** 任一会话忙 */
	busy: boolean
	reasoningOptions: readonly ChatReasoningOption[]
	notice: ChatNotice | null
}

export interface ChatSettingsTarget {
	readonly snapshot: ChatSettingsTargetSnapshot
	subscribe(listener: (snapshot: ChatSettingsTargetSnapshot) => void): () => void
	applySettings(input?: ChatSettingsInput): boolean
	resetSettings(): void
	dismissNotice(): void
}

/** 订阅设置目标；会话与会话组共用同一套面板 */
export function useChatSettings(target: ChatSettingsTarget): ChatSettingsTargetSnapshot {
	const subscribe = useCallback(
		(listener: (snapshot: ChatSettingsTargetSnapshot) => void) =>
			target.subscribe(listener),
		[target]
	)
	const getSnapshot = useCallback(() => target.snapshot, [target])
	return useSyncExternalStore(subscribe, getSnapshot, getSnapshot)
}
