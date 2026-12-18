import type { ReactNode } from 'react'

export type ChatIconName =
	| 'chat'
	| 'settings'
	| 'environment'
	| 'clear'
	| 'model'
	| 'attach'
	| 'send'
	| 'stop'
	| 'chevron'
	| 'back'
	| 'plus'

/** 组件内置线性图标；尺寸与描边在调用处控制 */
export function ChatIcon({ name, size = 14 }: { name: ChatIconName; size?: number }): ReactNode {
	const paths: Record<ChatIconName, ReactNode> = {
		chat: <path d="M2.5 3.5h11v7h-6l-3 2.5v-2.5h-2z" strokeLinejoin="round" />,
		settings: (
			<>
				<path d="M3 5h10M3 11h10" />
				<circle cx="6" cy="5" r="1.6" />
				<circle cx="10" cy="11" r="1.6" />
			</>
		),
		environment: (
			<>
				<path d="M8 2.6l4.7 2.7v5.4L8 13.4 3.3 10.7V5.3z" />
				<path d="M3.5 5.4L8 8l4.5-2.6M8 8v5.2" />
			</>
		),
		clear: <path d="M3 4.5h10M6 4.5V3h4v1.5M4.6 4.5l.6 8.5h5.6l.6-8.5" />,
		model: <path d="M8 1.8l1.6 4.6L14.2 8 9.6 9.6 8 14.2 6.4 9.6 1.8 8l4.6-1.6z" />,
		attach: (
			<path
				d="M6.2 8.6l3.4-3.4a2 2 0 0 1 2.8 2.8l-4.6 4.6a3.2 3.2 0 0 1-4.5-4.5l4.6-4.6"
				strokeLinecap="round"
			/>
		),
		send: <path d="M8 12.2V4.2M4.6 7.6L8 4.2l3.4 3.4" strokeLinejoin="round" />,
		stop: <rect x="5" y="5" width="6" height="6" rx="1" fill="currentColor" stroke="none" />,
		chevron: <path d="M4.5 6l3.5 3.5L11.5 6" />,
		back: <path d="M9.5 4.5L6 8l3.5 3.5" />,
		plus: <path d="M8 3.2v9.6M3.2 8h9.6" />,
	}

	return (
		<svg
			width={size}
			height={size}
			viewBox="0 0 16 16"
			aria-hidden="true"
			fill="none"
			stroke="currentColor"
			strokeWidth="1.4"
		>
			{paths[name]}
		</svg>
	)
}
