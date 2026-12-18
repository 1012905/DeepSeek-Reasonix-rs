import { ChatSession, type ChatSettingsInput } from '@rikka-agentjs/chat-core'
import { ChatPanel } from '@rikka-agentjs/chat-react'
import { useState } from 'react'

import { createSokobanAgent } from '../agent/agent'
import { FALLBACK_SETTINGS, loadStoredSettings, saveStoredSettings } from '../agent/settings'
import type { SokobanStore } from '../game/store'

const LABELS = { title: 'AI 助手' }

const EMPTY = (
	<div className="rk-chat__empty">
		<p className="rk-chat__empty-title">让 AI 帮你过</p>
		<p className="rk-chat__empty-hint">先在设置里填写接口地址与模型，再说「帮我过第 1 关」</p>
	</div>
)

class SokobanChatSession extends ChatSession {
	override applySettings(input: ChatSettingsInput = {}): boolean {
		if (!super.applySettings(input)) return false
		const apiKey = input.apiKey === null ? '' : input.apiKey?.trim() || undefined
		saveStoredSettings(this.snapshot.settings, apiKey)
		return true
	}

	override setReasoning(reasoning: string): void {
		super.setReasoning(reasoning)
		if (this.snapshot.settingsDirty || !loadStoredSettings()) return
		saveStoredSettings(this.snapshot.settings)
	}
}

function createSession(store: SokobanStore): ChatSession {
	const stored = loadStoredSettings()
	const agent = createSokobanAgent(store, stored ?? FALLBACK_SETTINGS, stored?.apiKey ?? '')
	return new SokobanChatSession({
		agent,
		getApiKey: () => loadStoredSettings()?.apiKey || undefined,
	})
}

export default function ChatSidebar({ store }: { store: SokobanStore }) {
	const [session] = useState(() => createSession(store))

	return (
		<aside className="chat-sidebar">
			<ChatPanel session={session} theme="light" labels={LABELS} empty={EMPTY} />
		</aside>
	)
}
