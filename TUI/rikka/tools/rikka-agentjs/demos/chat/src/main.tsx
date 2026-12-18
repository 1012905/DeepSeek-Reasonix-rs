import React from 'react'
import ReactDOM from 'react-dom/client'

import App from './App'
import { demoWorkspace } from './demo/session'

import './styles.css'
import '@rikka-agentjs/chat-react/theme.css'

async function start() {
	try {
		await demoWorkspace.hydrate()
	} catch (error) {
		console.error('Cannot restore demo chat', error)
	}

	ReactDOM.createRoot(document.getElementById('root') as HTMLElement).render(
		<React.StrictMode>
			<App />
		</React.StrictMode>
	)
}

void start()
