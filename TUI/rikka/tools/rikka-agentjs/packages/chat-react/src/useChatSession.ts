import type { ChatSession, ChatSnapshot } from '@rikka-agentjs/chat-core'
import { useCallback, useSyncExternalStore } from 'react'

/** 订阅会话快照；同一提交内引用不变 */
export function useChatSession(session: ChatSession): ChatSnapshot {
	const subscribe = useCallback(
		(onChange: () => void) => session.subscribe(onChange),
		[session]
	)
	const getSnapshot = useCallback(() => session.snapshot, [session])
	return useSyncExternalStore(subscribe, getSnapshot, getSnapshot)
}
