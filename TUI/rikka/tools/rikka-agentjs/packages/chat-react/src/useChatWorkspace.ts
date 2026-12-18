/**
 * 订阅会话组快照
 */
import type { ChatWorkspaceSnapshot, ChatWorkspaceStore } from '@rikka-agentjs/chat-core'
import { useCallback, useSyncExternalStore } from 'react'

export function useChatWorkspace(workspace: ChatWorkspaceStore): ChatWorkspaceSnapshot {
	const subscribe = useCallback(
		(listener: (snapshot: ChatWorkspaceSnapshot) => void) => workspace.subscribe(listener),
		[workspace]
	)
	const getSnapshot = useCallback(() => workspace.snapshot, [workspace])
	return useSyncExternalStore(subscribe, getSnapshot, getSnapshot)
}
