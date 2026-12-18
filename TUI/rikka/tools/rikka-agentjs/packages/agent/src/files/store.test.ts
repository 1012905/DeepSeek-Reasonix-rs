import { describe, expect, it, vi } from 'vitest'

import { AgentError } from '../errors'
import { VirtualFileStore } from './store'
import type { StoredVirtualFile, VirtualFilesConfig } from './types'

const text = (content: string): StoredVirtualFile => ({ content, mime: 'text/plain' })

function fakeStorage(initial: Record<string, StoredVirtualFile> = {}) {
	const load = vi.fn(async () => ({ ...initial }))
	const save = vi.fn(async (_files: Readonly<Record<string, StoredVirtualFile>>) => {})
	return { load, save }
}

function createStore(
	initial: Record<string, StoredVirtualFile> = {},
	config: Omit<VirtualFilesConfig, 'storage'> = {}
) {
	const storage = fakeStorage(initial)
	const store = new VirtualFileStore({ storage, ...config })
	return { store, storage }
}

describe('VirtualFileStore', () => {
	it('writes, lists and reads flat files', async () => {
		const { store } = createStore()

		await expect(store.write('a.js', 'hello')).resolves.toEqual({
			name: 'a.js',
			bytes: 5,
			lines: 1,
			created: true,
		})
		await expect(store.list()).resolves.toEqual([
			{ name: 'a.js', bytes: 5, lines: 1, mime: 'text/plain' },
		])
		await expect(store.read('a.js')).resolves.toEqual({
			name: 'a.js',
			content: 'hello',
			bytes: 5,
			lines: 1,
		})
		await expect(store.write('a.js', 'hi')).resolves.toMatchObject({ created: false })
	})

	it('counts UTF-8 bytes and lines', async () => {
		const { store } = createStore()

		await store.write('note.txt', '你\n好')

		await expect(store.list()).resolves.toEqual([
			{ name: 'note.txt', bytes: 7, lines: 2, mime: 'text/plain' },
		])
	})

	it('accepts valid flat names and rejects invalid ones', async () => {
		const { store } = createStore()

		for (const name of ['a.js', 'A_1-b.txt', 'a.b.c', 'a'.repeat(64)]) {
			await expect(store.write(name, 'x')).resolves.toMatchObject({ name })
		}
		for (const name of ['', '.hidden', 'a/b', 'a b', '中文.js', 'a'.repeat(65)]) {
			await expect(store.write(name, 'x')).rejects.toThrow('Invalid file name')
		}
		await expect(store.read('')).rejects.toThrow('Invalid file name')
	})

	it('rejects missing files', async () => {
		const { store } = createStore()

		await expect(store.read('missing.js')).rejects.toThrow('not found')
		await expect(store.delete('missing.js')).rejects.toThrow('not found')
		await expect(store.rename('missing.js', 'other.js')).rejects.toThrow('not found')
	})

	it('edits unique text and supports replaceAll', async () => {
		const { store } = createStore()
		await store.write('a.js', 'one two one')

		await expect(store.edit('a.js', 'one', '1')).rejects.toThrow('occurs 2 times')
		await expect(store.edit('a.js', 'one', '1', true)).resolves.toMatchObject({
			replacements: 2,
		})
		await expect(store.read('a.js')).resolves.toMatchObject({ content: '1 two 1' })
		await expect(store.edit('a.js', 'missing', 'x')).rejects.toThrow('not found')
		await expect(store.edit('a.js', '', 'x')).rejects.toThrow('non-empty')
	})

	it('does not interpret replacement patterns', async () => {
		const { store } = createStore()
		await store.write('a.js', 'abc')

		await store.edit('a.js', 'b', '$&x')

		await expect(store.read('a.js')).resolves.toMatchObject({ content: 'a$&xc' })
	})

	it('deletes and renames files', async () => {
		const { store } = createStore()
		await store.write('a.js', 'a')
		await store.write('b.js', 'b')

		await store.rename('a.js', 'c.js')
		await expect(store.list()).resolves.toMatchObject([{ name: 'b.js' }, { name: 'c.js' }])
		await expect(store.rename('c.js', 'b.js')).rejects.toThrow('already exists')
		await expect(store.rename('c.js', 'c.js')).rejects.toThrow('cannot be renamed to itself')

		await store.delete('c.js')
		await expect(store.list()).resolves.toMatchObject([{ name: 'b.js' }])
	})

	it('enforces file size, count and total byte limits', async () => {
		const { store } = createStore({}, { maxFileBytes: 4, maxFiles: 2, maxTotalBytes: 6 })

		await expect(store.write('a.js', '12345')).rejects.toThrow('limit is 4 bytes')
		await store.write('a.js', '1234')
		await store.write('b.js', '12')
		await expect(store.write('c.js', 'x')).rejects.toThrow('limited to 2 files')
		await expect(store.write('b.js', '123')).rejects.toThrow('limited to 6 bytes')
	})

	it('enforces file size on edit', async () => {
		const { store } = createStore({}, { maxFileBytes: 4 })
		await store.write('a.js', 'abcd')

		await expect(store.edit('a.js', 'abcd', 'abcde')).rejects.toThrow('limit is 4 bytes')
	})

	it('stores images as binary with mime and dimensions', async () => {
		const { store } = createStore()

		const written = await store.writeBinary('shot.png', 'AAAA', {
			mime: 'image/png',
			width: 10,
			height: 5,
		})

		expect(written).toEqual({
			name: 'shot.png',
			bytes: 3,
			lines: 0,
			mime: 'image/png',
			created: true,
		})
		await expect(store.list()).resolves.toEqual([
			{ name: 'shot.png', bytes: 3, lines: 0, mime: 'image/png' },
		])
		await expect(store.readBinary('shot.png')).resolves.toEqual({
			name: 'shot.png',
			base64: 'AAAA',
			mime: 'image/png',
			bytes: 3,
			width: 10,
			height: 5,
		})
	})

	it('keeps text and binary apart', async () => {
		const { store } = createStore()
		await store.writeBinary('shot.png', 'AAAA', { mime: 'image/png' })
		await store.write('a.js', 'alpha')

		await expect(store.read('shot.png')).rejects.toThrow('use view_image')
		await expect(store.readBinary('a.js')).rejects.toThrow('use file_read')
		await expect(store.edit('shot.png', 'a', 'b')).rejects.toThrow('not supported')
		await expect(store.write('shot.png', 'text')).rejects.toThrow('delete it before writing text')
		await expect(store.readAll()).resolves.toEqual({ 'a.js': 'alpha' })
	})

	it('enforces the binary byte limit and non-text mime', async () => {
		const { store } = createStore({}, { maxFileBytes: 16, maxBinaryBytes: 2 })

		await expect(
			store.writeBinary('big.png', 'AAAAA', { mime: 'image/png' })
		).rejects.toThrow('binary limit is 2 bytes')
		await expect(store.writeBinary('a.txt', 'AAAA', { mime: 'text/plain' })).rejects.toThrow(
			'non-text mime'
		)
		await expect(store.writeBinary('a.png', '', { mime: 'image/png' })).rejects.toThrow(
			'non-empty base64'
		)
	})

	it('keeps mime across rename and reports bytes on load', async () => {
		const { store } = createStore({ 'old.png': { content: 'AAAAAA', mime: 'image/png' } })

		await expect(store.list()).resolves.toEqual([
			{ name: 'old.png', bytes: 4, lines: 0, mime: 'image/png' },
		])
		await store.rename('old.png', 'new.png')
		await expect(store.readBinary('new.png')).resolves.toMatchObject({
			mime: 'image/png',
			bytes: 4,
		})
	})

	it('loads storage lazily, once for concurrent operations', async () => {
		const { store, storage } = createStore({ 'a.js': text('a') })

		expect(storage.load).not.toHaveBeenCalled()

		await Promise.all([store.list(), store.read('a.js'), store.readAll()])

		expect(storage.load).toHaveBeenCalledTimes(1)
		expect(storage.save).not.toHaveBeenCalled()
	})

	it('saves sorted snapshots only on mutations', async () => {
		const { store, storage } = createStore({ 'b.js': text('b'), 'a.js': text('a') })

		await store.write('c.js', 'c')

		expect(storage.save).toHaveBeenCalledTimes(1)
		expect(Object.keys(storage.save.mock.calls[0][0])).toEqual(['a.js', 'b.js', 'c.js'])
	})

	it('returns a sorted readAll snapshot', async () => {
		const { store } = createStore()
		await store.write('b.js', 'b')
		await store.write('a.js', 'a')

		const snapshot = await store.readAll()

		expect(Object.keys(snapshot)).toEqual(['a.js', 'b.js'])
		expect(snapshot).toEqual({ 'a.js': 'a', 'b.js': 'b' })
	})

	it('rolls back when saving fails', async () => {
		const { store, storage } = createStore()
		storage.save.mockRejectedValueOnce(new Error('disk full'))

		await expect(store.write('a.js', 'a')).rejects.toThrow('disk full')
		await expect(store.list()).resolves.toEqual([])

		await store.write('a.js', 'a')
		await expect(store.read('a.js')).resolves.toMatchObject({ content: 'a' })
	})

	it('keeps original content when an edit save fails', async () => {
		const { store, storage } = createStore({ 'a.js': text('one') })
		await store.read('a.js')

		storage.save.mockRejectedValueOnce(new Error('disk full'))

		await expect(store.edit('a.js', 'one', 'two')).rejects.toThrow('disk full')
		await expect(store.read('a.js')).resolves.toMatchObject({ content: 'one' })
	})

	it('rejects invalid storage data', async () => {
		const invalid: unknown[] = [
			[],
			new Map([['a.js', text('x')]]),
			{ 'bad/name': text('x') },
			{ 'a.js': 'x' },
			{ 'a.js': { content: 'x' } },
			{ 'a.js': { content: 'xxxxx', mime: 'text/plain' } },
		]

		for (const raw of invalid) {
			const store = new VirtualFileStore({
				storage: {
					load: async () => raw as Record<string, StoredVirtualFile>,
					save: async () => {},
				},
				maxFileBytes: 4,
			})
			await expect(store.list()).rejects.toThrow()
		}
	})

	it('enforces limits when loading stored files', async () => {
		const tooMany = Object.fromEntries(
			Array.from({ length: 3 }, (_, index) => [`f${index}.js`, text('x')])
		)
		const manyStore = new VirtualFileStore({ storage: fakeStorage(tooMany), maxFiles: 2 })
		await expect(manyStore.list()).rejects.toThrow('exceed the limit of 2')

		const largeStore = new VirtualFileStore({
			storage: fakeStorage({ 'a.js': text('12345') }),
			maxFileBytes: 4,
		})
		await expect(largeStore.list()).rejects.toThrow('limit is 4 bytes')

		const totalStore = new VirtualFileStore({
			storage: fakeStorage({ 'a.js': text('123'), 'b.js': text('123') }),
			maxTotalBytes: 5,
		})
		await expect(totalStore.list()).rejects.toThrow('limit of 5 bytes')
	})

	it('clears files without loading storage and saves an empty snapshot', async () => {
		const { store, storage } = createStore({ 'a.js': text('a') })

		await store.clear()

		expect(storage.load).not.toHaveBeenCalled()
		expect(storage.save).toHaveBeenCalledWith({})
		await expect(store.read('a.js')).rejects.toThrow('not found')
		expect(storage.load).not.toHaveBeenCalled()
	})

	it('keeps files when reset save fails', async () => {
		const { store, storage } = createStore({ 'a.js': text('a') })
		storage.save.mockRejectedValueOnce(new Error('disk full'))

		await expect(store.clear()).rejects.toThrow('disk full')
		await expect(store.read('a.js')).resolves.toMatchObject({ content: 'a' })
	})

	it('closes on dispose without saving', async () => {
		const { store, storage } = createStore({ 'a.js': text('a') })
		await store.read('a.js')

		store.dispose()

		expect(storage.save).not.toHaveBeenCalled()
		await expect(store.read('a.js')).rejects.toThrow('disposed')
		expect(storage.load).toHaveBeenCalledTimes(1)
	})

	it('serializes concurrent writes', async () => {
		const { store, storage } = createStore()

		await Promise.all([
			store.write('a.js', 'a'),
			store.write('b.js', 'b'),
			store.write('c.js', 'c'),
		])

		await expect(store.list()).resolves.toMatchObject([
			{ name: 'a.js' },
			{ name: 'b.js' },
			{ name: 'c.js' },
		])
		expect(storage.save).toHaveBeenCalledTimes(3)
	})

	it('applies concurrent edits to different parts of the same file', async () => {
		const { store } = createStore()
		await store.write('a.js', 'one two')

		await Promise.all([store.edit('a.js', 'one', '1'), store.edit('a.js', 'two', '2')])

		await expect(store.read('a.js')).resolves.toMatchObject({ content: '1 2' })
	})

	it('validates limits and storage methods', () => {
		expect(() => new VirtualFileStore({ maxFiles: 0 })).toThrow(AgentError)
		expect(() => new VirtualFileStore({ maxFileBytes: 1.5 })).toThrow(AgentError)
		expect(() => new VirtualFileStore({ maxBinaryBytes: -1 })).toThrow(AgentError)
		expect(() => new VirtualFileStore({ storage: {} as never })).toThrow(
			'Virtual files storage requires load() and save()'
		)
	})
})
