import type { ChatItem, ChatSession } from '@rikka-agentjs/chat-core'
import { type ReactNode, useEffect, useRef, useState } from 'react'

import { ChatMessage } from './ChatMessage'
import { cx, useChatLabels } from './context'
import { useChatSession } from './useChatSession'

export interface ChatMessageListProps {
	session: ChatSession
	/** 提供后用户消息出现「编辑」入口 */
	onEdit?: (item: Extract<ChatItem, { kind: 'user' }>) => void
	/** 空态；传 null 可完全隐藏 */
	empty?: ReactNode
	className?: string
}

const PIN_THRESHOLD = 48

/** 消息列表：贴底时自动跟随，离开底部后显示回到最新 */
export function ChatMessageList({ session, onEdit, empty, className }: ChatMessageListProps) {
	const snapshot = useChatSession(session)
	const labels = useChatLabels()
	const listRef = useRef<HTMLDivElement>(null)
	const pinned = useRef(true)
	const [detached, setDetached] = useState(false)

	useEffect(() => {
		const node = listRef.current
		if (!node) return
		const onScroll = () => {
			const near = node.scrollHeight - node.scrollTop - node.clientHeight < PIN_THRESHOLD
			pinned.current = near
			setDetached(!near)
		}
		node.addEventListener('scroll', onScroll, { passive: true })
		return () => node.removeEventListener('scroll', onScroll)
	}, [])

	useEffect(() => {
		const node = listRef.current
		if (node && pinned.current) node.scrollTop = node.scrollHeight
	}, [snapshot.items, snapshot.draft.text])

	const jump = () => {
		const node = listRef.current
		if (!node) return
		pinned.current = true
		setDetached(false)
		node.scrollTop = node.scrollHeight
	}

	return (
		<div className={cx('rk-chat__thread', className)}>
			<div
				className="rk-chat__list"
				ref={listRef}
				role="log"
				aria-live={snapshot.status === 'running' ? 'off' : 'polite'}
			>
				{snapshot.empty ? (
					empty !== undefined ? (
						empty
					) : (
						<div className="rk-chat__empty">
							<p className="rk-chat__empty-title">{labels.empty}</p>
						</div>
					)
				) : (
					snapshot.items.map((item) => (
						<ChatMessage
							key={item.id}
							item={item}
							running={snapshot.status === 'running'}
							onEdit={onEdit}
						/>
					))
				)}
			</div>
			{detached && (
				<button type="button" className="rk-chat__jump" onClick={jump}>
					{labels.jumpToLatest}
				</button>
			)}
		</div>
	)
}
