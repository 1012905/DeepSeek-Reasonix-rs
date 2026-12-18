import type { ChatToolCallView } from '@rikka-agentjs/chat-core'

import { cx, useChatLabels } from './context'

export interface ChatToolCallProps {
	call: ChatToolCallView
	/** 会话运行中：没有结果的调用显示为执行中，否则显示为已中断 */
	running: boolean
	className?: string
}

/** 单个工具调用：名称、参数摘要、状态与可展开结果 */
export function ChatToolCall({ call, running, className }: ChatToolCallProps) {
	const labels = useChatLabels()
	const state = call.status === 'pending' ? (running ? 'running' : 'interrupted') : call.status
	const statusText =
		call.status === 'done'
			? labels.toolDone
			: call.status === 'error'
				? labels.toolFailed
				: running
					? labels.toolPending
					: labels.interrupted

	return (
		<div className={cx('rk-chat__tool', className)} data-state={state}>
			<div className="rk-chat__tool-head">
				<code className="rk-chat__tool-name">{call.name}</code>
				<span className="rk-chat__tool-state">{statusText}</span>
			</div>
			{call.preview !== '' && (
				<code className="rk-chat__tool-args" title={call.arguments}>
					{call.preview}
				</code>
			)}
			{call.content !== undefined && (
				<details className="rk-chat__tool-detail">
					<summary>{labels.toolResult}</summary>
					<pre className="rk-chat__tool-output">{call.content}</pre>
				</details>
			)}
		</div>
	)
}
