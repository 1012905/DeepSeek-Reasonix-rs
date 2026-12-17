import { InlineCodeRuntime } from '@rikka-agentjs/code-runtime'
import { describe, expect, it, vi } from 'vitest'

import { Agent } from './Agent'
import type { StoredVirtualFile } from './files/types'
import { DEFAULT_CAPABILITIES, callTool, createTestLLM, type FakeReply } from './testing/mock'
import type { AgentConfig, AgentMessage } from './types'

function history(turns: number): AgentMessage[] {
	return Array.from({ length: turns }, (_, index) => [
		{ id: `u${index}`, role: 'user' as const, content: 'x'.repeat(80), createdAt: index * 2 },
		{
			id: `a${index}`,
			role: 'assistant' as const,
			content: 'x'.repeat(80),
			createdAt: index * 2 + 1,
		},
	]).flat()
}

function filesAgent(replies: FakeReply[], config: Partial<AgentConfig> = {}) {
	const test = createTestLLM(replies)
	const agent = new Agent({
		llm: test.llm,
		stream: false,
		presentation: 'code',
		codeRuntime: new InlineCodeRuntime(),
		files: {},
		...config,
	})
	return { ...test, agent }
}

function collectToolResults(agent: Agent) {
	const results: { name: string; content: string; isError: boolean }[] = []
	agent.on('toolresult', (event) => {
		if (!event.nested) {
			results.push({ name: event.name, content: event.content, isError: event.isError })
		}
	})
	return results
}

describe('virtual files integration', () => {
	it('requires code presentation', () => {
		const { llm } = createTestLLM([])

		expect(() => new Agent({ llm, presentation: 'native', files: {} })).toThrow(
			'requires presentation "code"'
		)
	})

	it('rejects a code API namespace named args', () => {
		expect(() => filesAgent([], { codeApis: [{ name: 'args' }] })).toThrow('"args" is reserved')
	})

	it('projects file tools and run when files are enabled', async () => {
		const { agent, bodies } = filesAgent([{ content: 'ok' }])

		await agent.send('go')

		const wireNames = (bodies[0].tools as { function: { name: string } }[]).map(
			(tool) => tool.function.name
		)
		expect(wireNames).toEqual([
			'file_check_js',
			'file_delete',
			'file_edit',
			'file_grep',
			'file_ls',
			'file_read',
			'file_rename',
			'file_write',
			'run',
			'run_code',
			'view_image',
		])

		const byName = new Map(agent.environment.tools.map((tool) => [tool.name, tool]))
		expect(byName.get('file_read')).toMatchObject({
			modelFacing: true,
			codeCallable: true,
			readOnly: true,
		})
		expect(byName.get('file_write')).toMatchObject({
			modelFacing: true,
			codeCallable: true,
			readOnly: false,
		})
		expect(byName.get('run')).toMatchObject({ modelFacing: true, codeCallable: false })
		expect(byName.get('run_code')).toMatchObject({ modelFacing: true, codeCallable: false })

		const code = agent.environment.code!
		expect(code.bindings).toContain('tools.file_write')
		expect(code.bindings).not.toContain('tools.run')
		expect(code.bindings).not.toContain('tools.run_code')

		const system = bodies[0].messages[0].content as string
		expect(system).toContain('## Virtual files')
		expect(system).toContain('declare const args: unknown')
		expect(system).toContain('file_write(args:')
		expect(system).not.toContain('run(args:')
		expect(system).not.toContain('run_code(args:')
	})

	it('writes, checks and runs a stored file end to end', async () => {
		const { agent } = filesAgent([
			{
				toolCalls: [
					callTool(
						'file_write',
						{ path: 'solve.js', content: 'inspect(args.value)' },
						'write'
					),
				],
			},
			{ toolCalls: [callTool('file_check_js', { path: 'solve.js' }, 'check')] },
			{ toolCalls: [callTool('run', { path: 'solve.js', args: { value: 7 } }, 'run')] },
			{ toolCalls: [callTool('file_read', { path: 'solve.js' }, 'read')] },
			{ content: 'done' },
		])
		const results = collectToolResults(agent)

		const result = await agent.send('go')

		expect(result.message).toBe('done')
		expect(results.map((entry) => entry.name)).toEqual([
			'file_write',
			'file_check_js',
			'run',
			'file_read',
		])
		expect(results[0]).toMatchObject({
			content: expect.stringContaining('Created "solve.js"'),
			isError: false,
		})
		expect(results[1]).toMatchObject({ content: 'OK', isError: false })
		expect(results[2]).toMatchObject({ content: '7', isError: false })
		expect(results[3].content).toContain('# solve.js (lines 1-1 of 1)')
		expect(results[3].content).toContain('inspect(args.value)')
	})

	it('clears files and persists an empty snapshot on reset', async () => {
		const data: Record<string, StoredVirtualFile> = {}
		const save = vi.fn(async (files: Readonly<Record<string, StoredVirtualFile>>) => {
			for (const key of Object.keys(data)) delete data[key]
			Object.assign(data, files)
		})
		const storage = { load: async () => ({ ...data }), save }
		const { agent } = filesAgent(
			[
				{ toolCalls: [callTool('file_write', { path: 'a.js', content: 'x' }, 'write')] },
				{ content: 'written' },
				{ toolCalls: [callTool('file_ls', {}, 'list')] },
				{ content: 'listed' },
			],
			{ files: { storage } }
		)

		await agent.send('go')
		expect(data['a.js']).toEqual({ content: 'x', mime: 'text/plain' })

		agent.reset()
		await vi.waitFor(() => expect(save).toHaveBeenLastCalledWith({}))
		expect(data).toEqual({})

		const results = collectToolResults(agent)
		await agent.send('again')

		expect(results[0]).toMatchObject({ name: 'file_ls', content: 'No files' })
		expect(save).toHaveBeenCalledTimes(2)
	})

	it('keeps files through rewind', async () => {
		const { agent } = filesAgent([
			{ toolCalls: [callTool('file_write', { path: 'a.js', content: 'x' }, 'write')] },
			{ content: 'written' },
			{ toolCalls: [callTool('file_ls', {}, 'list')] },
			{ content: 'listed' },
		])
		await agent.send('go')

		agent.rewind(agent.snapshot.messages[0].id)
		const results = collectToolResults(agent)
		await agent.send('again')

		expect(results[0]).toMatchObject({
			name: 'file_ls',
			content: expect.stringContaining('a.js'),
		})
	})

	it('keeps files through regenerate and replaceMessages', async () => {
		const { agent } = filesAgent([
			{ toolCalls: [callTool('file_write', { path: 'a.js', content: 'x' }, 'write')] },
			{ content: 'written' },
			{ toolCalls: [callTool('file_ls', {}, 'list')] },
			{ content: 'listed' },
			{ toolCalls: [callTool('file_ls', {}, 'list')] },
			{ content: 'listed again' },
		])
		await agent.send('go')
		const results = collectToolResults(agent)

		await agent.regenerate()
		expect(results[0]).toMatchObject({
			name: 'file_ls',
			content: expect.stringContaining('a.js'),
		})

		agent.replaceMessages([])
		await agent.send('again')
		expect(results[1]).toMatchObject({
			name: 'file_ls',
			content: expect.stringContaining('a.js'),
		})
	})

	it('keeps files through compression', async () => {
		const { agent } = filesAgent(
			[
				{ toolCalls: [callTool('file_write', { path: 'a.js', content: 'x' }, 'write')] },
				{ content: 'written' },
				{ content: 'summary text' },
				{ toolCalls: [callTool('file_ls', {}, 'list')] },
				{ content: 'listed' },
			],
			{ initialMessages: history(3), compression: { keepRecentTurns: 2 } }
		)

		await agent.send('go')
		const compressed = await agent.compress({ force: true })
		expect(compressed.changed).toBe(true)

		const results = collectToolResults(agent)
		await agent.send('again')

		expect(results[0]).toMatchObject({
			name: 'file_ls',
			content: expect.stringContaining('a.js'),
		})
	})

	it('loads persisted files into a new agent', async () => {
		const data: Record<string, StoredVirtualFile> = {}
		const storage = {
			load: async () => ({ ...data }),
			save: async (files: Readonly<Record<string, StoredVirtualFile>>) => {
				for (const key of Object.keys(data)) delete data[key]
				Object.assign(data, files)
			},
		}

		const first = filesAgent(
			[
				{ toolCalls: [callTool('file_write', { path: 'a.js', content: 'x' }, 'write')] },
				{ content: 'written' },
			],
			{ files: { storage } }
		)
		await first.agent.send('go')
		first.agent.dispose()
		expect(data['a.js']).toEqual({ content: 'x', mime: 'text/plain' })

		const second = filesAgent(
			[
				{ toolCalls: [callTool('file_ls', {}, 'list')] },
				{ content: 'listed' },
			],
			{ files: { storage } }
		)
		const results = collectToolResults(second.agent)
		await second.agent.send('go')

		expect(results[0]).toMatchObject({
			name: 'file_ls',
			content: expect.stringContaining('a.js'),
		})
	})

	it('injects view_image pictures into one request only', async () => {
		const data: Record<string, StoredVirtualFile> = {
			'shot.png': { content: 'AAAA', mime: 'image/png', width: 2, height: 1 },
		}
		const storage = {
			load: async () => ({ ...data }),
			save: async (files: Readonly<Record<string, StoredVirtualFile>>) => {
				for (const key of Object.keys(data)) delete data[key]
				Object.assign(data, files)
			},
		}
		const { llm, bodies } = createTestLLM(
			[
				{ toolCalls: [callTool('view_image', { path: 'shot.png' }, 'view')] },
				{ content: 'seen' },
				{ content: 'again' },
			],
			{ capabilities: { ...DEFAULT_CAPABILITIES, vision: true } }
		)
		const agent = new Agent({
			llm,
			stream: false,
			presentation: 'code',
			codeRuntime: new InlineCodeRuntime(),
			files: { storage },
		})

		await agent.send('look')

		expect(JSON.stringify(bodies[0].messages)).not.toContain('base64,AAAA')
		expect(JSON.stringify(bodies[1].messages)).toContain('base64,AAAA')
		expect(agent.trace.turns[0].steps[1].request.visualContexts).toEqual([
			{ label: 'shot.png', width: 2, height: 1, injected: true },
		])
		expect(JSON.stringify(agent.snapshot.messages)).not.toContain('base64,AAAA')

		// 取走即清空，下一轮不再附带
		await agent.send('again')
		expect(JSON.stringify(bodies[2].messages)).not.toContain('base64,AAAA')

		agent.dispose()
	})
})
