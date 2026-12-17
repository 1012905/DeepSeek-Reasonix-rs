import * as z from 'zod/v4'
import { describe, expect, it } from 'vitest'

import { RUN_CODE_TOOL, RUN_FILE_TOOL } from '../presentation/code'
import { ToolRegistry, tool } from '../tools/registry'
import { buildCodeSdkPrompt } from './sdk'

function makeRegistry(): ToolRegistry {
	const registry = new ToolRegistry()
	registry.register(
		'search',
		tool({
			description: 'Search the web\nand return results',
			inputSchema: z.object({
				query: z.string(),
				limit: z.number().optional(),
				tags: z.array(z.string()).optional(),
				mode: z.enum(['fast', 'deep']).optional(),
			}),
			outputSchema: z.object({
				results: z.array(z.object({ title: z.string(), url: z.string() })),
			}),
			execute: async () => ({ content: '' }),
		})
	)
	registry.register(
		'zap',
		tool({
			description: 'Zap',
			inputSchema: z.object({}),
			execute: async () => ({ content: '' }),
		})
	)
	registry.register(
		'alpha-tool',
		tool({
			description: 'Quoted name',
			inputSchema: z.object({ flag: z.boolean() }),
			outputSchema: z.boolean(),
			execute: async () => ({ content: '' }),
		})
	)
	registry.register(RUN_CODE_TOOL, {
		description: 'Reserved',
		inputSchema: z.object({ code: z.string() }),
		execute: async () => ({ content: '' }),
	})
	return registry
}

describe('buildCodeSdkPrompt', () => {
	it('renders sorted tool declarations with argument and output types', () => {
		const prompt = buildCodeSdkPrompt(makeRegistry())

		expect(prompt).toContain('## Code mode')
		expect(prompt).toContain('top-level await')
		expect(prompt).toContain('declare const tools: {')
		expect(prompt).toContain('declare function inspect(...values: unknown[]): void')
		expect(prompt).toContain('declare class ToolCallError extends Error')

		expect(prompt).toContain('/** Search the web and return results */')
		expect(prompt).toContain('search(args: {')
		expect(prompt).toContain('query: string')
		expect(prompt).toContain('limit?: number')
		expect(prompt).toContain('tags?: string[]')
		expect(prompt).toContain('mode?: "fast" | "deep"')
		expect(prompt).toContain('Promise<{')
		expect(prompt).toContain('results: {')

		expect(prompt).toContain('zap(args: Record<string, unknown>): Promise<unknown>')
		expect(prompt).toContain('"alpha-tool"(args: {')
		expect(prompt).toContain('Promise<boolean>')
	})

	it('excludes run_code from the program bindings', () => {
		const prompt = buildCodeSdkPrompt(makeRegistry())
		expect(prompt).not.toContain('run_code(args')
	})

	it('excludes tools listed as wire-only', () => {
		const registry = makeRegistry()
		registry.register(RUN_FILE_TOOL, {
			description: 'Run a stored file',
			inputSchema: z.object({ path: z.string() }),
			execute: async () => ({ content: '' }),
		})

		expect(buildCodeSdkPrompt(registry)).toContain('run(args:')
		expect(
			buildCodeSdkPrompt(registry, undefined, { wireOnlyTools: [RUN_FILE_TOOL] })
		).not.toContain('run(args:')
	})

	it('describes virtual files and declares args when files are enabled', () => {
		const registry = makeRegistry()
		registry.register(RUN_FILE_TOOL, {
			description: 'Run a stored file',
			inputSchema: z.object({ path: z.string() }),
			execute: async () => ({ content: '' }),
		})
		const options = { wireOnlyTools: [RUN_FILE_TOOL], files: true }

		const prompt = buildCodeSdkPrompt(registry, undefined, options)

		expect(prompt).toContain('## Virtual files')
		expect(prompt).toContain('Files are flat (no directories)')
		expect(prompt).toContain('declare const args: unknown')
		expect(prompt).toContain('file_check_js')
		expect(prompt).toContain('run is not available inside programs')
		expect(prompt).not.toContain('run(args:')
		expect(buildCodeSdkPrompt(registry, undefined, options)).toBe(prompt)
	})

	it('omits virtual file instructions without files', () => {
		const prompt = buildCodeSdkPrompt(makeRegistry())
		expect(prompt).not.toContain('## Virtual files')
		expect(prompt).not.toContain('declare const args')
		expect(
			buildCodeSdkPrompt(makeRegistry(), undefined, { wireOnlyTools: [RUN_FILE_TOOL] })
		).not.toContain('## Virtual files')
	})

	it('sorts tools by name for stable bytes', () => {
		const prompt = buildCodeSdkPrompt(makeRegistry())
		expect(prompt.indexOf('"alpha-tool"')).toBeLessThan(prompt.indexOf('search('))
		expect(prompt.indexOf('search(')).toBeLessThan(prompt.indexOf('zap('))
		expect(buildCodeSdkPrompt(makeRegistry())).toBe(prompt)
	})

	it('describes per-call output when callOutput is enabled', () => {
		const registry = makeRegistry()

		expect(buildCodeSdkPrompt(registry)).not.toContain('Each successful call appends')
		expect(
			buildCodeSdkPrompt(registry, undefined, { callOutput: true })
		).toContain('Each successful call appends `name: ok`')
	})

	it('omits tools when only run_code exists', () => {
		const registry = new ToolRegistry()
		registry.register(RUN_CODE_TOOL, {
			description: 'Reserved',
			inputSchema: z.object({ code: z.string() }),
			execute: async () => ({ content: '' }),
		})
		expect(buildCodeSdkPrompt(registry)).not.toContain('declare const tools')
	})
})
