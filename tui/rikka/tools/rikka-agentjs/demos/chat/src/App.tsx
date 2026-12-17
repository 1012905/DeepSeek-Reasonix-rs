import { ChatPanel } from '@rikka-agentjs/chat-react'

import { demoCatalog } from './demo/catalog'
import { demoWorkspace } from './demo/session'

export default function App() {
	return (
		<main className="demo-shell">
			<ChatPanel workspace={demoWorkspace} modelCatalog={demoCatalog} />
		</main>
	)
}
