import { Agent, type AgentConfig } from '@rikka-agentjs/agent'
import { createBrowserPlugin, type BrowserPluginConfig } from '@rikka-agentjs/browser'

export type PageAgentConfig = AgentConfig & BrowserPluginConfig

/** 组合糖：Agent + 浏览器插件 */
export class PageAgent extends Agent {
	constructor(config: PageAgentConfig) {
		super({
			...config,
			plugins: [...(config.plugins ?? []), createBrowserPlugin(config)],
		})
	}
}
