/**
 * 虚拟文件表：扁平文本与二进制、限额、串行操作与快照式持久化
 */
import { AgentError } from '../errors'
import type {
	StoredVirtualFile,
	VirtualBinaryWriteMeta,
	VirtualFileBinaryRead,
	VirtualFileBinaryWriteResult,
	VirtualFileEditResult,
	VirtualFileRead,
	VirtualFileStorage,
	VirtualFileSummary,
	VirtualFilesConfig,
	VirtualFileWriteResult,
} from './types'
import { TEXT_MIME, isTextMime } from './types'

const DEFAULT_MAX_FILE_BYTES = 10 * 1024 * 1024
const DEFAULT_MAX_FILES = 100
const DEFAULT_MAX_TOTAL_BYTES = 500 * 1024 * 1024
const NAME_PATTERN = /^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/
const encoder = new TextEncoder()

interface Entry {
	content: string
	bytes: number
	lines: number
	mime: string
	width?: number
	height?: number
}

export class VirtualFileStore {
	private readonly storage: VirtualFileStorage | undefined
	private readonly maxFileBytes: number
	private readonly maxBinaryBytes: number
	private readonly maxFiles: number
	private readonly maxTotalBytes: number
	private entries = new Map<string, Entry>()
	private totalBytes = 0
	private loaded = false
	private disposed = false
	private queue: Promise<unknown> = Promise.resolve()

	constructor(config: VirtualFilesConfig = {}) {
		if (config.storage) {
			if (
				typeof config.storage.load !== 'function' ||
				typeof config.storage.save !== 'function'
			) {
				throw new AgentError('Virtual files storage requires load() and save()')
			}
		}
		this.storage = config.storage
		this.maxFileBytes = positiveLimit(config.maxFileBytes, DEFAULT_MAX_FILE_BYTES, 'maxFileBytes')
		this.maxBinaryBytes = positiveLimit(
			config.maxBinaryBytes,
			this.maxFileBytes,
			'maxBinaryBytes'
		)
		this.maxFiles = positiveLimit(config.maxFiles, DEFAULT_MAX_FILES, 'maxFiles')
		this.maxTotalBytes = positiveLimit(
			config.maxTotalBytes,
			DEFAULT_MAX_TOTAL_BYTES,
			'maxTotalBytes'
		)
	}

	async list(): Promise<VirtualFileSummary[]> {
		return this.enqueue(async () => {
			await this.ensureLoaded()
			return this.sortedEntries().map(([name, entry]) => summary(name, entry))
		})
	}

	async read(name: string): Promise<VirtualFileRead> {
		assertName(name)
		return this.enqueue(async () => {
			await this.ensureLoaded()
			const entry = requireEntry(this.entries, name)
			if (!isTextMime(entry.mime)) {
				throw new Error(`File "${name}" is ${entry.mime}; use view_image to look at it`)
			}
			return { name, content: entry.content, bytes: entry.bytes, lines: entry.lines }
		})
	}

	async readBinary(name: string): Promise<VirtualFileBinaryRead> {
		assertName(name)
		return this.enqueue(async () => {
			await this.ensureLoaded()
			const entry = requireEntry(this.entries, name)
			if (isTextMime(entry.mime)) {
				throw new Error(`File "${name}" is text; use file_read`)
			}
			return {
				name,
				base64: entry.content,
				mime: entry.mime,
				bytes: entry.bytes,
				...(entry.width !== undefined ? { width: entry.width } : {}),
				...(entry.height !== undefined ? { height: entry.height } : {}),
			}
		})
	}

	/** 只返回文本文件；二进制不参与检索 */
	async readAll(): Promise<Record<string, string>> {
		return this.enqueue(async () => {
			await this.ensureLoaded()
			const output: Record<string, string> = {}
			for (const name of [...this.entries.keys()].sort(compareNames)) {
				const entry = this.entries.get(name)!
				if (isTextMime(entry.mime)) output[name] = entry.content
			}
			return output
		})
	}

	async write(name: string, content: string): Promise<VirtualFileWriteResult> {
		assertName(name)
		if (typeof content !== 'string') throw new Error(`Content for "${name}" must be a string`)
		const bytes = byteLength(content)
		if (bytes > this.maxFileBytes) {
			throw new Error(
				`File "${name}" is ${bytes} bytes; the limit is ${this.maxFileBytes} bytes`
			)
		}
		const lines = countLines(content)
		return this.enqueue(async () => {
			await this.ensureLoaded()
			const existing = this.entries.get(name)
			if (existing && !isTextMime(existing.mime)) {
				throw new Error(`File "${name}" is ${existing.mime}; delete it before writing text`)
			}
			this.assertRoom(existing, bytes)
			const next = new Map(this.entries)
			next.set(name, { content, bytes, lines, mime: TEXT_MIME })
			await this.persist(next)
			this.entries = next
			this.totalBytes = this.totalBytes - (existing?.bytes ?? 0) + bytes
			return { name, bytes, lines, created: existing === undefined }
		})
	}

	async writeBinary(
		name: string,
		base64: string,
		meta: VirtualBinaryWriteMeta
	): Promise<VirtualFileBinaryWriteResult> {
		assertName(name)
		if (typeof base64 !== 'string' || base64 === '') {
			throw new Error(`Content for "${name}" must be a non-empty base64 string`)
		}
		if (typeof meta?.mime !== 'string' || meta.mime === '' || isTextMime(meta.mime)) {
			throw new Error(`File "${name}" needs a non-text mime, got ${JSON.stringify(meta?.mime)}`)
		}
		const bytes = base64Bytes(base64)
		if (bytes > this.maxBinaryBytes) {
			throw new Error(
				`File "${name}" is ${bytes} bytes; the binary limit is ${this.maxBinaryBytes} bytes`
			)
		}
		return this.enqueue(async () => {
			await this.ensureLoaded()
			const existing = this.entries.get(name)
			this.assertRoom(existing, bytes)
			const next = new Map(this.entries)
			next.set(name, {
				content: base64,
				bytes,
				lines: 0,
				mime: meta.mime,
				...(meta.width !== undefined ? { width: meta.width } : {}),
				...(meta.height !== undefined ? { height: meta.height } : {}),
			})
			await this.persist(next)
			this.entries = next
			this.totalBytes = this.totalBytes - (existing?.bytes ?? 0) + bytes
			return {
				name,
				bytes,
				lines: 0,
				mime: meta.mime,
				created: existing === undefined,
			}
		})
	}

	async edit(
		name: string,
		oldText: string,
		newText: string,
		replaceAll = false
	): Promise<VirtualFileEditResult> {
		assertName(name)
		if (typeof oldText !== 'string' || oldText === '') {
			throw new Error(`Search text for "${name}" must be a non-empty string`)
		}
		if (typeof newText !== 'string') throw new Error(`Replacement for "${name}" must be a string`)
		return this.enqueue(async () => {
			await this.ensureLoaded()
			const existing = requireEntry(this.entries, name)
			if (!isTextMime(existing.mime)) {
				throw new Error(`File "${name}" is ${existing.mime}; text edits are not supported`)
			}
			const matches = findMatches(existing.content, oldText)
			if (matches.length === 0) throw new Error(`Search text not found in "${name}"`)
			if (!replaceAll && matches.length > 1) {
				throw new Error(
					`Search text occurs ${matches.length} times in "${name}" at lines ${lineNumbers(existing.content, matches).join(', ')}; include more context or replace all`
				)
			}
			const content = replaceAll
				? existing.content.split(oldText).join(newText)
				: replaceOnce(existing.content, oldText, newText)
			const bytes = byteLength(content)
			if (bytes > this.maxFileBytes) {
				throw new Error(
					`File "${name}" is ${bytes} bytes; the limit is ${this.maxFileBytes} bytes`
				)
			}
			const total = this.totalBytes - existing.bytes + bytes
			if (total > this.maxTotalBytes) {
				throw new Error(`Virtual files are limited to ${this.maxTotalBytes} bytes`)
			}
			const lines = countLines(content)
			const next = new Map(this.entries)
			next.set(name, { content, bytes, lines, mime: existing.mime })
			await this.persist(next)
			this.entries = next
			this.totalBytes = total
			return {
				name,
				bytes,
				lines,
				replacements: replaceAll ? matches.length : 1,
			}
		})
	}

	async delete(name: string): Promise<void> {
		assertName(name)
		return this.enqueue(async () => {
			await this.ensureLoaded()
			const existing = requireEntry(this.entries, name)
			const next = new Map(this.entries)
			next.delete(name)
			await this.persist(next)
			this.entries = next
			this.totalBytes -= existing.bytes
		})
	}

	async rename(from: string, to: string): Promise<void> {
		assertName(from)
		assertName(to)
		if (from === to) throw new Error(`File "${from}" cannot be renamed to itself`)
		return this.enqueue(async () => {
			await this.ensureLoaded()
			const existing = requireEntry(this.entries, from)
			if (this.entries.has(to)) throw new Error(`File "${to}" already exists`)
			const next = new Map(this.entries)
			next.delete(from)
			next.set(to, existing)
			await this.persist(next)
			this.entries = next
		})
	}

	/** 保存空快照后清空内存；保存失败时保留原有文件 */
	async clear(): Promise<void> {
		return this.enqueue(async () => {
			await this.persist(new Map())
			this.loaded = true
			this.entries = new Map()
			this.totalBytes = 0
		})
	}

	/** 标记终止：拒绝后续操作，待已排队操作结束后释放内存；不写 storage */
	dispose(): void {
		if (this.disposed) return
		this.disposed = true
		void this.queue.then(() => {
			this.entries = new Map()
			this.totalBytes = 0
		})
	}

	private assertRoom(existing: Entry | undefined, bytes: number): void {
		if (!existing && this.entries.size >= this.maxFiles) {
			throw new Error(`Virtual files are limited to ${this.maxFiles} files`)
		}
		const total = this.totalBytes - (existing?.bytes ?? 0) + bytes
		if (total > this.maxTotalBytes) {
			throw new Error(`Virtual files are limited to ${this.maxTotalBytes} bytes`)
		}
	}

	private enqueue<T>(operation: () => Promise<T> | T): Promise<T> {
		const guarded = (): Promise<T> | T => {
			if (this.disposed) throw new Error('Virtual file store disposed')
			return operation()
		}
		const run = this.queue.then(guarded, guarded)
		this.queue = run.then(
			() => undefined,
			() => undefined
		)
		return run
	}

	private async ensureLoaded(): Promise<void> {
		if (this.loaded) return
		if (!this.storage) {
			this.loaded = true
			return
		}
		const raw = await this.storage.load()
		if (
			!raw ||
			typeof raw !== 'object' ||
			Array.isArray(raw) ||
			Object.prototype.toString.call(raw) !== '[object Object]'
		) {
			throw new Error('Virtual file storage load() must return a plain object')
		}
		const entries = new Map<string, Entry>()
		let total = 0
		for (const [name, stored] of Object.entries(raw)) {
			assertName(name)
			if (
				!stored ||
				typeof stored !== 'object' ||
				typeof stored.content !== 'string' ||
				typeof stored.mime !== 'string' ||
				stored.mime === ''
			) {
				throw new Error(`Stored file "${name}" must be { content, mime }`)
			}
			const text = isTextMime(stored.mime)
			const bytes = text ? byteLength(stored.content) : base64Bytes(stored.content)
			const limit = text ? this.maxFileBytes : this.maxBinaryBytes
			if (bytes > limit) {
				throw new Error(`Stored file "${name}" is ${bytes} bytes; the limit is ${limit} bytes`)
			}
			if (entries.size >= this.maxFiles) {
				throw new Error(`Stored files exceed the limit of ${this.maxFiles}`)
			}
			total += bytes
			if (total > this.maxTotalBytes) {
				throw new Error(`Stored files exceed the limit of ${this.maxTotalBytes} bytes`)
			}
			entries.set(name, {
				content: stored.content,
				bytes,
				lines: text ? countLines(stored.content) : 0,
				mime: stored.mime,
				...(stored.width !== undefined ? { width: stored.width } : {}),
				...(stored.height !== undefined ? { height: stored.height } : {}),
			})
		}
		this.entries = entries
		this.totalBytes = total
		this.loaded = true
	}

	private async persist(entries: Map<string, Entry>): Promise<void> {
		if (!this.storage) return
		await this.storage.save(snapshot(entries))
	}

	private sortedEntries(): [string, Entry][] {
		return [...this.entries.entries()].sort(([left], [right]) => compareNames(left, right))
	}
}

function summary(name: string, entry: Entry): VirtualFileSummary {
	return { name, bytes: entry.bytes, lines: entry.lines, mime: entry.mime }
}

function requireEntry(entries: Map<string, Entry>, name: string): Entry {
	const entry = entries.get(name)
	if (!entry) throw new Error(`File "${name}" not found`)
	return entry
}

function positiveLimit(value: number | undefined, fallback: number, label: string): number {
	if (value === undefined) return fallback
	if (!Number.isInteger(value) || value <= 0) {
		throw new AgentError(`Virtual files "${label}" must be a positive integer`)
	}
	return value
}

function assertName(name: string): void {
	if (typeof name !== 'string' || !NAME_PATTERN.test(name)) {
		throw new Error(
			`Invalid file name ${JSON.stringify(name)}; use letters, digits, dot, dash or underscore, max 64 characters`
		)
	}
}

function byteLength(text: string): number {
	return encoder.encode(text).length
}

/** base64 折算成原始字节；无 padding 也能算 */
function base64Bytes(value: string): number {
	const padding = value.endsWith('==') ? 2 : value.endsWith('=') ? 1 : 0
	return Math.floor((value.length * 3) / 4) - padding
}

function countLines(content: string): number {
	if (content === '') return 0
	let lines = 1
	for (let index = 0; index < content.length; index += 1) {
		if (content.charCodeAt(index) === 10) lines += 1
	}
	return lines
}

function findMatches(content: string, search: string): number[] {
	const indexes: number[] = []
	let index = 0
	for (;;) {
		const found = content.indexOf(search, index)
		if (found < 0) return indexes
		indexes.push(found)
		index = found + search.length
	}
}

/** 每个匹配起点所在的行号，1-based */
function lineNumbers(content: string, indexes: readonly number[]): number[] {
	const lines: number[] = []
	let line = 1
	let cursor = 0
	for (const index of indexes) {
		for (; cursor < index; cursor += 1) {
			if (content.charCodeAt(cursor) === 10) line += 1
		}
		lines.push(line)
	}
	return lines
}

function replaceOnce(content: string, search: string, replacement: string): string {
	const index = content.indexOf(search)
	return content.slice(0, index) + replacement + content.slice(index + search.length)
}

function compareNames(left: string, right: string): number {
	return left < right ? -1 : left > right ? 1 : 0
}

function snapshot(entries: Map<string, Entry>): Record<string, StoredVirtualFile> {
	const output: Record<string, StoredVirtualFile> = {}
	for (const name of [...entries.keys()].sort(compareNames)) {
		const entry = entries.get(name)!
		output[name] = {
			content: entry.content,
			mime: entry.mime,
			...(entry.width !== undefined ? { width: entry.width } : {}),
			...(entry.height !== undefined ? { height: entry.height } : {}),
		}
	}
	return output
}
