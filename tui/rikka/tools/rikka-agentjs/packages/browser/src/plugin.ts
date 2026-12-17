/**
 * 浏览器插件：组合 controller、工具、提示词、页面上下文与遮罩生命周期
 */
import type { AgentPlugin } from '@rikka-agentjs/agent'

import { PageController, type BrowserState } from './controller/PageController'
import BROWSER_PROMPT from './prompt.md?raw'
import { createBrowserTools } from './tools'
import type { BrowserPluginConfig } from './types'

const PLUGIN_NAME = 'browser'

export function createBrowserPlugin(config: BrowserPluginConfig = {}): AgentPlugin {
	const controller = new PageController({
		viewportExpansion: config.viewportExpansion,
		interactiveBlacklist: config.interactiveBlacklist,
		interactiveWhitelist: config.interactiveWhitelist,
		includeAttributes: config.includeAttributes,
		highlightOpacity: config.highlightOpacity,
		highlightLabelOpacity: config.highlightLabelOpacity,
		keepSemanticTags: config.keepSemanticTags,
	})

	const tools =
		config.enableTools === false
			? {}
			: createBrowserTools(controller, {
					enableExecuteJavascript: config.enableExecuteJavascript ?? false,
				})

	let unsubscribe: (() => void) | null = null

	return {
		name: PLUGIN_NAME,
		systemPrompt: BROWSER_PROMPT,
		tools,
		context: async () =>
			formatBrowserState(await controller.getBrowserState(), config.transformPageContent),
		setup(agent) {
			if (!config.enableMask) return

			controller.initMask()
			unsubscribe = agent.subscribe((snapshot) => {
				if (snapshot.status === 'running') void controller.showMask()
				else void controller.hideMask()
			})
		},
		dispose() {
			unsubscribe?.()
			unsubscribe = null
			controller.dispose()
		},
	}
}

export async function formatBrowserState(
	state: BrowserState,
	transform?: (content: string) => string | Promise<string>
): Promise<string> {
	const content = transform ? await transform(state.content) : state.content
	return `<browser_state>\n${state.header}\n${content}\n${state.footer}\n</browser_state>`
}
