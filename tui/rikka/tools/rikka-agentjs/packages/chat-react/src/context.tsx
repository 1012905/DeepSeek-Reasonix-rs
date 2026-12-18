import { createContext, useContext, type ReactNode } from 'react'

import { builtinLabels, type ChatLabels } from './labels'

const LabelsContext = createContext<ChatLabels>(builtinLabels('zh'))

export function ChatLabelsProvider({
	labels,
	children,
}: {
	labels: ChatLabels
	children: ReactNode
}) {
	return <LabelsContext.Provider value={labels}>{children}</LabelsContext.Provider>
}

export function useChatLabels(): ChatLabels {
	return useContext(LabelsContext)
}

export function cx(...values: (string | false | null | undefined)[]): string {
	return values.filter(Boolean).join(' ')
}
