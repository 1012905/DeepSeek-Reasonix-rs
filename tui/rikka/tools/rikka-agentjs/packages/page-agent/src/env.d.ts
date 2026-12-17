/// <reference types="vite/client" />

import type { PageAgent } from './PageAgent'

declare global {
	interface Window {
		rikkaAgentjs?: PageAgent
		rikkaAgentjsConfig?: {
			model?: string
			baseURL?: string
			apiKey?: string
		}
	}
}
