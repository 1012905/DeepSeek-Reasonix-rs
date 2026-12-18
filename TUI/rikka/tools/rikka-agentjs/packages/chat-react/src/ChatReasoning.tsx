import { useEffect, useRef, useState } from 'react'

import { cx, useChatLabels } from './context'

export interface ChatReasoningProps {
	text: string
	/** 流式输出中：默认展开，结束后未被人为展开则自动收起 */
	streaming: boolean
	className?: string
}

/** 思考过程折叠块 */
export function ChatReasoning({ text, streaming, className }: ChatReasoningProps) {
	const labels = useChatLabels()
	const [open, setOpen] = useState(streaming)
	const touched = useRef(false)

	useEffect(() => {
		if (!streaming && !touched.current) setOpen(false)
	}, [streaming])

	return (
		<details
			className={cx('rk-chat__reasoning', className)}
			open={open}
			onToggle={(event) => {
				touched.current = true
				setOpen(event.currentTarget.open)
			}}
		>
			<summary className="rk-chat__reasoning-head">
				<span>{labels.reasoning}</span>
				{streaming && (
					<span className="rk-chat__tag" data-state="live">
						{labels.reasoningLive}
					</span>
				)}
			</summary>
			<pre className="rk-chat__reasoning-body">{text}</pre>
		</details>
	)
}
