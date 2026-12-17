import { PROGRAM_BYTES_LIMIT } from '@rikka-agentjs/code-runtime'
import { describe, expect, it } from 'vitest'

import type { ToolContext, VisualContextImage } from '../types'
import { VirtualFileStore } from './store'
import { createFileTools } from './tools'
import { FILE_TOOL_NAMES } from './types'
import type { VirtualFilesConfig } from './types'

function setup(config: Omit<VirtualFilesConfig, 'storage'> = {}) {
	const store = new VirtualFileStore(config)
	const tools = createFileTools(store, { programGlobals: ['tools'] })
	const ctx: ToolContext = { signal: new AbortController().signal, callId: 'call' }
	return { store, tools, ctx }
}

describe('file tools', () => {
	it('exposes all file tools with read-only flags', () => {
		const { tools } = setup()

		expect(Object.keys(tools)).toEqual([...FILE_TOOL_NAMES])
		for (const name of ['file_read', 'file_grep', 'file_ls', 'file_check_js'] as const) {
			expect(tools[name].readOnly).toBe(true)
		}
		for (const name of ['file_write', 'file_edit', 'file_delete', 'file_rename'] as const) {
			expect(tools[name].readOnly).toBeFalsy()
		}
	})

	it('writes and reads files with a range header', async () => {
		const { tools, ctx } = setup()

		const written = await tools.file_write.execute({ path: 'a.js', content: 'one\ntwo' }, ctx)
		expect(written.value).toEqual({
			path: 'a.js',
			bytes: 7,
			lines: 2,
			created: true,
		})
		expect(written.content).toContain('Created "a.js"')

		const read = await tools.file_read.execute({ path: 'a.js' }, ctx)
		expect(read.value).toEqual({
			path: 'a.js',
			content: 'one\ntwo',
			startLine: 1,
			endLine: 2,
			totalLines: 2,
			truncated: false,
		})
		expect(read.content).toBe('# a.js (lines 1-2 of 2)\none\ntwo')

		const overwritten = await tools.file_write.execute({ path: 'a.js', content: 'hi' }, ctx)
		expect(overwritten.value).toMatchObject({ created: false })
	})

	it('reads empty files and paginates', async () => {
		const { tools, ctx } = setup()
		await tools.file_write.execute({ path: 'empty.txt', content: '' }, ctx)

		const empty = await tools.file_read.execute({ path: 'empty.txt' }, ctx)
		expect(empty.value).toEqual({
			path: 'empty.txt',
			content: '',
			startLine: 0,
			endLine: 0,
			totalLines: 0,
			truncated: false,
		})
		expect(empty.content).toBe('# empty.txt (empty)')

		const lines = Array.from({ length: 500 }, (_, index) => `line${index + 1}`)
		await tools.file_write.execute({ path: 'big.txt', content: lines.join('\n') }, ctx)

		const page = await tools.file_read.execute({ path: 'big.txt', offset: 10, limit: 5 }, ctx)
		expect(page.value).toEqual({
			path: 'big.txt',
			content: 'line10\nline11\nline12\nline13\nline14',
			startLine: 10,
			endLine: 14,
			totalLines: 500,
			truncated: false,
		})
		expect(page.content).toBe(
			'# big.txt (lines 10-14 of 500)\nline10\nline11\nline12\nline13\nline14'
		)

		await expect(tools.file_read.execute({ path: 'big.txt', offset: 600 }, ctx)).rejects.toThrow(
			'beyond'
		)
	})

	it('returns an over-budget line whole', async () => {
		const { tools, ctx } = setup()
		await tools.file_write.execute({ path: 'long.txt', content: 'x'.repeat(20_000) }, ctx)

		const result = await tools.file_read.execute({ path: 'long.txt' }, ctx)
		const value = result.value as {
			content: string
			startLine: number
			endLine: number
			truncated: boolean
		}

		expect(value.content).toHaveLength(20_000)
		expect(value.startLine).toBe(1)
		expect(value.endLine).toBe(1)
		expect(value.truncated).toBe(false)
		expect(result.content).not.toContain('truncated')
	})

	it('edits unique text and supports replaceAll', async () => {
		const { tools, ctx } = setup()
		await tools.file_write.execute({ path: 'a.js', content: 'one two one' }, ctx)

		await expect(
			tools.file_edit.execute({ path: 'a.js', oldText: 'one', newText: '1' }, ctx)
		).rejects.toThrow('occurs 2 times')

		const edited = await tools.file_edit.execute(
			{ path: 'a.js', oldText: 'one', newText: '1', replaceAll: true },
			ctx
		)
		expect(edited.value).toMatchObject({ path: 'a.js', replacements: 2 })
		expect(edited.content).toContain('Replaced 2 occurrence(s)')

		await tools.file_edit.execute({ path: 'a.js', oldText: 'two', newText: '2' }, ctx)
		const read = await tools.file_read.execute({ path: 'a.js' }, ctx)
		expect(read.value).toMatchObject({ content: '1 2 1' })
	})

	it('deletes, renames and lists files', async () => {
		const { tools, ctx } = setup()

		expect(await tools.file_ls.execute({}, ctx)).toMatchObject({
			content: 'No files',
			value: { files: [] },
		})

		await tools.file_write.execute({ path: 'b.js', content: 'b' }, ctx)
		await tools.file_write.execute({ path: 'a.js', content: 'a' }, ctx)

		const listed = await tools.file_ls.execute({}, ctx)
		expect(listed.value).toMatchObject({ files: [{ name: 'a.js' }, { name: 'b.js' }] })
		expect(listed.content).toContain('a.js\ttext/plain\t1 bytes\t1 lines')

		await tools.file_rename.execute({ from: 'a.js', to: 'c.js' }, ctx)
		await expect(tools.file_rename.execute({ from: 'c.js', to: 'b.js' }, ctx)).rejects.toThrow(
			'already exists'
		)

		await tools.file_delete.execute({ path: 'c.js' }, ctx)
		await expect(tools.file_delete.execute({ path: 'c.js' }, ctx)).rejects.toThrow('not found')
		const remaining = await tools.file_ls.execute({}, ctx)
		expect(remaining.value).toMatchObject({ files: [{ name: 'b.js' }] })
	})

	it('greps with regex, path filters and match limits', async () => {
		const { tools, ctx } = setup()
		await tools.file_write.execute({ path: 'a.js', content: 'alpha\nbeta\nALPHA' }, ctx)
		await tools.file_write.execute({ path: 'b.js', content: 'alpha' }, ctx)

		const all = await tools.file_grep.execute({ pattern: 'alpha', ignoreCase: true }, ctx)
		expect(all.value).toMatchObject({
			matches: [
				{ path: 'a.js', line: 1, text: 'alpha' },
				{ path: 'a.js', line: 3, text: 'ALPHA' },
				{ path: 'b.js', line: 1, text: 'alpha' },
			],
			truncated: false,
		})
		expect(all.content).toContain('a.js:1: alpha')

		const one = await tools.file_grep.execute({ pattern: 'alpha', path: 'b.js' }, ctx)
		expect(one.value).toMatchObject({ matches: [{ path: 'b.js', line: 1, text: 'alpha' }] })

		const none = await tools.file_grep.execute({ pattern: 'zzz' }, ctx)
		expect(none.content).toBe('No matches')
		expect(none.value).toMatchObject({ matches: [], truncated: false })

		await expect(tools.file_grep.execute({ pattern: '(' }, ctx)).rejects.toThrow(
			'Invalid regular expression'
		)
		await expect(
			tools.file_grep.execute({ pattern: 'alpha', path: 'missing.js' }, ctx)
		).rejects.toThrow('not found')

		await tools.file_write.execute({ path: 'many.txt', content: 'x\nx\nx\nx\nx' }, ctx)
		const limited = await tools.file_grep.execute(
			{ pattern: 'x', path: 'many.txt', maxMatches: 2 },
			ctx
		)
		expect(limited.value).toMatchObject({
			matches: [{ line: 1 }, { line: 2 }],
			truncated: true,
		})
	})

	it('truncates long grep lines', async () => {
		const { tools, ctx } = setup()
		await tools.file_write.execute({ path: 'long.txt', content: 'y'.repeat(600) }, ctx)

		const result = await tools.file_grep.execute({ pattern: 'y', path: 'long.txt' }, ctx)
		const value = result.value as { matches: { text: string }[] }

		expect(value.matches[0]?.text).toHaveLength(501)
		expect(value.matches[0]?.text.endsWith('…')).toBe(true)
	})

	it('checks stored JavaScript syntax with program globals and args', async () => {
		const { tools, ctx } = setup()
		await tools.file_write.execute({ path: 'ok.js', content: 'return args.value' }, ctx)
		await expect(tools.file_check_js.execute({ path: 'ok.js' }, ctx)).resolves.toEqual({
			content: 'OK',
			value: { ok: true },
		})

		await tools.file_write.execute({ path: 'bad.js', content: 'return (' }, ctx)
		await expect(tools.file_check_js.execute({ path: 'bad.js' }, ctx)).rejects.toThrow(
			'Syntax error'
		)

		await tools.file_write.execute({ path: 'args.js', content: 'let args = 1' }, ctx)
		await expect(tools.file_check_js.execute({ path: 'args.js' }, ctx)).rejects.toThrow(
			'Syntax error'
		)

		await tools.file_write.execute({ path: 'tools.js', content: 'let tools = 1' }, ctx)
		await expect(tools.file_check_js.execute({ path: 'tools.js' }, ctx)).rejects.toThrow(
			'Syntax error'
		)
	})

	it('rejects files larger than the run program limit', async () => {
		const { tools, ctx } = setup({
			maxFileBytes: PROGRAM_BYTES_LIMIT * 2,
			maxTotalBytes: PROGRAM_BYTES_LIMIT * 2,
		})
		await tools.file_write.execute({ path: 'huge.js', content: 'x'.repeat(PROGRAM_BYTES_LIMIT + 1) }, ctx)

		await expect(tools.file_check_js.execute({ path: 'huge.js' }, ctx)).rejects.toThrow(
			String(PROGRAM_BYTES_LIMIT)
		)
	})

	it('attaches images and keeps binary out of text paths', async () => {
		const attached: { image: VisualContextImage; label: string }[] = []
		const store = new VirtualFileStore()
		const tools = createFileTools(store, {
			programGlobals: ['tools'],
			attachVisual: (image, label) => {
				attached.push({ image, label })
				return true
			},
		})
		const ctx: ToolContext = { signal: new AbortController().signal, callId: 'call' }
		await store.writeBinary('shot.png', 'AAAA', { mime: 'image/png', width: 4, height: 2 })
		await store.write('a.js', 'alpha')

		const result = await tools.view_image.execute({ path: 'shot.png' }, ctx)

		expect(result.content).toBe('Attached "shot.png" (4×2, 3 bytes) for the next request')
		expect(result.value).toMatchObject({ path: 'shot.png', mime: 'image/png', attached: true })
		expect(attached[0]?.label).toBe('shot.png')
		expect(attached[0]?.image).toMatchObject({
			url: 'data:image/png;base64,AAAA',
			mimeType: 'image/png',
			width: 4,
			height: 2,
		})

		await expect(tools.view_image.execute({ path: 'a.js' }, ctx)).rejects.toThrow('use file_read')
		await expect(tools.file_read.execute({ path: 'shot.png' }, ctx)).rejects.toThrow(
			'use view_image'
		)
		await expect(
			tools.file_write.execute({ path: 'shot.png', content: 'text' }, ctx)
		).rejects.toThrow('delete it before writing text')
		const matches = await tools.file_grep.execute({ pattern: 'A' }, ctx)
		expect(matches.content).toBe('No matches')
	})

	it('reports no vision instead of failing', async () => {
		const store = new VirtualFileStore()
		const tools = createFileTools(store, {
			programGlobals: ['tools'],
			attachVisual: () => false,
		})
		const ctx: ToolContext = { signal: new AbortController().signal, callId: 'call' }
		await store.writeBinary('shot.png', 'AAAA', { mime: 'image/png' })

		const result = await tools.view_image.execute({ path: 'shot.png' }, ctx)

		expect(result.value).toMatchObject({ path: 'shot.png', attached: false })
		expect(result.content).toContain('no vision capability')
	})
})
