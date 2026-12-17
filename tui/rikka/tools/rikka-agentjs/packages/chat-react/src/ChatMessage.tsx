import type { ChatItem } from '@rikka-agentjs/chat-core'
import { useEffect, useRef, useState } from 'react'

import { ChatMarkdown } from './ChatMarkdown'
import { ChatReasoning } from './ChatReasoning'
import { ChatToolCall } from './ChatToolCall'
import { cx, useChatLabels } from './context'

export interface ChatMessageProps {
	item: ChatItem
	running: boolean
	onEdit?: (item: Extract<ChatItem, { kind: 'user' }>) => void
	className?: string
}

/** 单条消息：用户、助手（含思考与工具）与压缩摘要 */
export function ChatMessage({ item, running, onEdit, className }: ChatMessageProps) {
	const labels = useChatLabels()

	if (item.kind === 'user') {
		return (
			<article
				className={cx('rk-chat__msg', className)}
				data-role="user"
				aria-label={labels.messageFromUser}
			>
				<UserContent item={item} running={running} onEdit={onEdit} />
			</article>
		)
	}

	if (item.kind === 'summary') {
		return (
			<article className={cx('rk-chat__msg', className)} data-role="summary">
				<SummaryContent item={item} />
			</article>
		)
	}

	return (
		<article
			className={cx('rk-chat__msg', className)}
			data-role="assistant"
			data-state={item.streaming ? 'streaming' : undefined}
			aria-label={labels.messageFromAssistant}
		>
			<AssistantContent item={item} running={running} />
		</article>
	)
}

function UserContent({
	item,
	running,
	onEdit,
}: {
	item: Extract<ChatItem, { kind: 'user' }>
	running: boolean
	onEdit?: ChatMessageProps['onEdit']
}) {
	const labels = useChatLabels()
	return (
		<>
			{item.images.length > 0 && (
				<div className="rk-chat__images">
					{item.images.map((url, index) => (
						<img
							// 地址可能重复，索引参与键
							key={`${index}-${url.slice(0, 24)}`}
							className="rk-chat__image"
							src={url}
							alt=""
							loading="lazy"
						/>
					))}
				</div>
			)}
			{item.text !== '' && <div className="rk-chat__text">{item.text}</div>}
			{onEdit && !running && item.text !== '' && (
				<div className="rk-chat__msg-actions">
					<button type="button" className="rk-chat__action" onClick={() => onEdit(item)}>
						{labels.edit}
					</button>
				</div>
			)}
		</>
	)
}

function SummaryContent({ item }: { item: Extract<ChatItem, { kind: 'summary' }> }) {
	const labels = useChatLabels()
	return (
		<>
			<span className="rk-chat__summary-label">{labels.summary}</span>
			<div className="rk-chat__text">{item.text}</div>
		</>
	)
}

function AssistantContent({
	item,
	running,
}: {
	item: Extract<ChatItem, { kind: 'assistant' }>
	running: boolean
}) {
	const labels = useChatLabels()
	const { copied, copy } = useCopy(item.text)

	return (
		<>
			{item.reasoning !== undefined && item.reasoning !== '' && (
				<ChatReasoning text={item.reasoning} streaming={item.streaming} />
			)}
			{item.text !== '' && <ChatMarkdown text={item.text} streaming={item.streaming} />}
			{item.streaming && item.text.trim() === '' && (
				<span className="rk-chat__cursor" aria-hidden="true" />
			)}
			{item.tools.length > 0 && (
				<div className="rk-chat__tools">
					{item.tools.map((call) => (
						<ChatToolCall key={call.id} call={call} running={running} />
					))}
				</div>
			)}
			{(item.interrupted || (item.text !== '' && !item.streaming)) && (
				<div className="rk-chat__msg-actions">
					{item.interrupted && (
						<span className="rk-chat__tag" data-state="warn">
							{labels.interrupted}
						</span>
					)}
					{item.text !== '' && !item.streaming && (
						<button type="button" className="rk-chat__action" onClick={copy}>
							{copied ? labels.copied : labels.copy}
						</button>
					)}
				</div>
			)}
		</>
	)
}

function useCopy(text: string) {
	const [copied, setCopied] = useState(false)
	const timer = useRef<ReturnType<typeof setTimeout> | null>(null)

	useEffect(
		() => () => {
			if (timer.current) clearTimeout(timer.current)
		},
		[]
	)

	const copy = () => {
		const clipboard = typeof navigator === 'undefined' ? undefined : navigator.clipboard
		if (!clipboard || text === '') return
		void clipboard
			.writeText(text)
			.then(() => {
				setCopied(true)
				if (timer.current) clearTimeout(timer.current)
				timer.current = setTimeout(() => setCopied(false), 1500)
			})
			.catch(() => {
				// 剪贴板不可用时保持按钮原状
			})
	}

	return { copied, copy }
}
