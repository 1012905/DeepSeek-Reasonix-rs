import type { ChatSession } from '@rikka-agentjs/chat-core'

import { cx, useChatLabels } from './context'
import { useChatSession } from './useChatSession'

export interface ChatContextMeterProps {
	session: ChatSession
	/** 是否显示手动压缩按钮，默认 true */
	showCompress?: boolean
	className?: string
}

/** 上下文占用条：左侧压缩按钮，百分比、阈值告警 */
export function ChatContextMeter({ session, showCompress = true, className }: ChatContextMeterProps) {
	const snapshot = useChatSession(session)
	const labels = useChatLabels()
	const { context } = snapshot
	const percent = Math.round(context.ratio * 100)
	const threshold = Math.round(context.threshold * 100)
	const level = percent >= 90 ? 'danger' : percent >= threshold ? 'warn' : 'ok'

	return (
		<div
			className={cx('rk-chat__context', className)}
			data-level={level}
			title={`${labels.context}: ${context.estimatedTokens} / ${context.contextWindow}`}
		>
			{showCompress && (
				<button
					type="button"
					className="rk-chat__context-action"
					disabled={!snapshot.canCompress}
					onClick={() => void session.compress()}
				>
					{labels.compress}
				</button>
			)}
			<span className="rk-chat__context-label">{labels.context}</span>
			<span className="rk-chat__context-value">{percent}%</span>
			<span className="rk-chat__context-bar">
				<span
					className="rk-chat__context-fill"
					style={{ width: `${Math.min(100, Math.max(0, percent))}%` }}
				/>
			</span>
		</div>
	)
}
