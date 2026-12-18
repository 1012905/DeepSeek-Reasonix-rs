/**
 * 浏览器工具：闭包持有 PageController，编号来自 `<browser_state>`
 */
import type { Tool } from '@rikka-agentjs/agent'
import * as z from 'zod/v4'

import type { PageController } from './controller/PageController'
import { waitFor } from './controller/utils'

export interface BrowserToolOptions {
	/** 开放实验性 execute_javascript 工具 */
	enableExecuteJavascript?: boolean
}

export function createBrowserTools(
	controller: PageController,
	options: BrowserToolOptions = {}
): Record<string, Tool> {
	const tools: Record<string, Tool> = {
		click_element_by_index: {
			description: 'Click an interactive element by its index',
			inputSchema: z.object({
				index: z.int().min(0),
			}),
			execute: async (input: { index: number }) => {
				const result = await controller.clickElement(input.index)
				return { content: result.message }
			},
		},

		input_text: {
			description: 'Click an interactive input element by its index and type text into it',
			inputSchema: z.object({
				index: z.int().min(0),
				text: z.string(),
			}),
			execute: async (input: { index: number; text: string }) => {
				const result = await controller.inputText(input.index, input.text)
				return { content: result.message }
			},
		},

		select_dropdown_option: {
			description:
				'Select a dropdown option by the index of the select element and the text of the option',
			inputSchema: z.object({
				index: z.int().min(0),
				text: z.string(),
			}),
			execute: async (input: { index: number; text: string }) => {
				const result = await controller.selectOption(input.index, input.text)
				return { content: result.message }
			},
		},

		scroll: {
			description:
				'Scroll vertically. Without index: scrolls the document. With index: scrolls the container at that index (or its nearest scrollable ancestor). Use the index of a data-scrollable element to scroll a specific area.',
			inputSchema: z.object({
				down: z.boolean().default(true),
				num_pages: z.number().min(0).max(10).default(0.1),
				pixels: z.number().int().min(0).optional(),
				index: z.number().int().min(0).optional(),
			}),
			execute: async (input: {
				down: boolean
				num_pages: number
				pixels?: number
				index?: number
			}) => {
				const result = await controller.scroll({
					down: input.down,
					numPages: input.num_pages,
					pixels: input.pixels,
					index: input.index,
				})
				return { content: result.message }
			},
		},

		scroll_horizontally: {
			description:
				'Scroll horizontally. Without index: scrolls the document. With index: scrolls the container at that index (or its nearest scrollable ancestor). Use the index of a data-scrollable element to scroll a specific area.',
			inputSchema: z.object({
				right: z.boolean().default(true),
				pixels: z.number().int().min(0),
				index: z.number().int().min(0).optional(),
			}),
			execute: async (input: { right: boolean; pixels: number; index?: number }) => {
				const result = await controller.scrollHorizontally(input)
				return { content: result.message }
			},
		},

		wait: {
			description:
				'Wait for x seconds. Use it when the page or data is still loading; time already spent since the last page update is deducted.',
			inputSchema: z.object({
				seconds: z.number().min(1).max(10).default(1),
			}),
			execute: async (input: { seconds: number }, { signal }) => {
				const lastTimeUpdate = await controller.getLastUpdateTime()
				const secondsSinceLastUpdate = (Date.now() - lastTimeUpdate) / 1000
				const actualWaitTime = Math.max(0, input.seconds - secondsSinceLastUpdate)
				await waitFor(actualWaitTime, signal)

				const waitedSeconds = (secondsSinceLastUpdate + actualWaitTime).toFixed(2)
				return { content: `✅ Waited for ${waitedSeconds} seconds.` }
			},
		},
	}

	if (options.enableExecuteJavascript) {
		tools.execute_javascript = {
			description:
				'Execute JavaScript code on the current page. Supports async/await syntax. Use with caution! ' +
				'An `AbortSignal` named `signal` is available in scope: long-running async code MUST honor it ' +
				'(e.g. `await fetch(url, { signal })`, or `signal.throwIfAborted()` in loops)',
			inputSchema: z.object({
				script: z.string(),
			}),
			execute: async (input: { script: string }, { signal }) => {
				const result = await controller.executeJavascript(input.script, signal)
				signal.throwIfAborted()
				return { content: result.message }
			},
		}
	}

	return tools
}
