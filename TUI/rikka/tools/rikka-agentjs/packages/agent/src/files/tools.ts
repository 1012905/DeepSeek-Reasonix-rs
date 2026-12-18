/**
 * 虚拟文件工具：读写、编辑、检索与语法检查
 */
import { PROGRAM_BYTES_LIMIT, checkProgramSyntax } from '@rikka-agentjs/code-runtime'
import * as z from 'zod/v4'

import { ToolExecutionError } from '../tools/execute'
import { tool } from '../tools/registry'
import type { Tool, VisualContextImage } from '../types'
import { errorMessage } from '../utils'
import type { VirtualFileStore } from './store'
import { isTextMime } from './types'
import type { FileToolName } from './types'

const DEFAULT_READ_LINES = 200
const MAX_READ_LINES = 400
const MAX_READ_BYTES = 16 * 1024
const DEFAULT_GREP_MATCHES = 100
const MAX_GREP_MATCHES = 200
const MAX_GREP_PATTERN = 200
const MAX_GREP_LINE = 500
const encoder = new TextEncoder()

const fileWriteInput = z.object({
	path: z.string().min(1).describe('Flat file name'),
	content: z.string().describe('Full file content'),
})

const fileReadInput = z.object({
	path: z.string().min(1).describe('Flat file name'),
	offset: z.number().int().min(1).optional().describe('First line to read, 1-based'),
	limit: z.number().int().min(1).optional().describe('Maximum number of lines to read'),
})

const fileEditInput = z.object({
	path: z.string().min(1).describe('Flat file name'),
	oldText: z.string().min(1).describe('Exact text to replace'),
	newText: z.string().describe('Replacement text'),
	replaceAll: z.boolean().optional().describe('Replace every occurrence instead of requiring a unique match'),
})

const fileDeleteInput = z.object({
	path: z.string().min(1).describe('Flat file name'),
})

const fileRenameInput = z.object({
	from: z.string().min(1).describe('Existing flat file name'),
	to: z.string().min(1).describe('New flat file name'),
})

const fileGrepInput = z.object({
	pattern: z.string().min(1).max(MAX_GREP_PATTERN).describe('JavaScript regular expression'),
	path: z.string().min(1).optional().describe('Search only this flat file'),
	ignoreCase: z.boolean().optional().describe('Case-insensitive search'),
	maxMatches: z
		.number()
		.int()
		.min(1)
		.max(MAX_GREP_MATCHES)
		.optional()
		.describe('Maximum matches to return'),
})

const fileLsInput = z.object({})

const fileCheckInput = z.object({
	path: z.string().min(1).describe('Flat file name'),
})

const fileWriteOutput = z.object({
	path: z.string(),
	bytes: z.number().int(),
	lines: z.number().int(),
	created: z.boolean(),
})

const fileReadOutput = z.object({
	path: z.string(),
	content: z.string(),
	startLine: z.number().int(),
	endLine: z.number().int(),
	totalLines: z.number().int(),
	truncated: z.boolean(),
})

const fileEditOutput = z.object({
	path: z.string(),
	bytes: z.number().int(),
	lines: z.number().int(),
	replacements: z.number().int(),
})

const fileDeleteOutput = z.object({
	path: z.string(),
})

const fileRenameOutput = z.object({
	from: z.string(),
	to: z.string(),
})

const fileGrepOutput = z.object({
	matches: z.array(
		z.object({
			path: z.string(),
			line: z.number().int(),
			text: z.string(),
		})
	),
	truncated: z.boolean(),
})

const fileLsOutput = z.object({
	files: z.array(
		z.object({
			name: z.string(),
			bytes: z.number().int(),
			lines: z.number().int(),
		})
	),
})

const fileCheckOutput = z.object({
	ok: z.literal(true),
})

const viewImageInput = z.object({
	path: z.string().min(1).describe('Stored image file name'),
})

const viewImageOutput = z.object({
	path: z.string(),
	mime: z.string(),
	width: z.number().int().optional(),
	height: z.number().int().optional(),
	attached: z.boolean(),
})

export interface FileToolsOptions {
	/** 程序内可见的绑定根名，如 tools、termgrid；用于 check_js 的语法校验 */
	programGlobals: readonly string[]
	/** 把图片交给会话的视觉队列；返回是否接受，模型无视觉时返回 false */
	attachVisual?: (image: VisualContextImage, label: string) => boolean
}

interface GrepMatch {
	path: string
	line: number
	text: string
}
function writeTool(store: VirtualFileStore): Tool {
	return tool({
		description: 'Create or overwrite a flat text file',
		inputSchema: fileWriteInput,
		outputSchema: fileWriteOutput,
		async execute(args) {
			const result = await store.write(args.path, args.content)
			return {
				content: `${result.created ? 'Created' : 'Overwrote'} "${result.name}" (${result.bytes} bytes)`,
				value: {
					path: result.name,
					bytes: result.bytes,
					lines: result.lines,
					created: result.created,
				},
			}
		},
	})
}

function readTool(store: VirtualFileStore): Tool {
	return tool({
		description:
			'Read a flat text file by line range; defaults to 200 lines and 16 KiB per call, long lines are returned whole',
		inputSchema: fileReadInput,
		outputSchema: fileReadOutput,
		readOnly: true,
		async execute(args) {
			const file = await store.read(args.path)
			if (file.lines === 0) {
				return {
					content: `# ${args.path} (empty)`,
					value: {
						path: args.path,
						content: '',
						startLine: 0,
						endLine: 0,
						totalLines: 0,
						truncated: false,
					},
				}
			}
			const offset = args.offset ?? 1
			if (offset > file.lines) {
				throw new ToolExecutionError(
					`Offset ${offset} is beyond the file "${args.path}" (${file.lines} lines)`
				)
			}
			const limit = Math.min(args.limit ?? DEFAULT_READ_LINES, MAX_READ_LINES)
			const lines = file.content.split('\n')
			const startIndex = offset - 1
			const endIndex = Math.min(file.lines, startIndex + limit)
			const selected: string[] = []
			let usedBytes = 0
			let truncated = false
			for (let index = startIndex; index < endIndex; index += 1) {
				const line = lines[index] ?? ''
				const separator = selected.length === 0 ? 0 : 1
				const size = byteLength(line) + separator
				if (usedBytes + size > MAX_READ_BYTES) {
					if (selected.length === 0) {
						// 单行超过预算时整行返回，避免剩余内容再也读不回来
						selected.push(line)
						truncated = index + 1 < endIndex
					} else {
						truncated = true
					}
					break
				}
				selected.push(line)
				usedBytes += size
			}
			const content = selected.join('\n')
			const startLine = startIndex + 1
			const endLine = startIndex + selected.length
			const header = `# ${args.path} (lines ${startLine}-${endLine} of ${file.lines}${truncated ? ', truncated' : ''})`
			return {
				content: content === '' ? header : `${header}\n${content}`,
				value: {
					path: args.path,
					content,
					startLine,
					endLine,
					totalLines: file.lines,
					truncated,
				},
			}
		},
	})
}

function editTool(store: VirtualFileStore): Tool {
	return tool({
		description:
			'Replace exact text in a flat file; oldText must occur once unless replaceAll is true',
		inputSchema: fileEditInput,
		outputSchema: fileEditOutput,
		async execute(args) {
			const result = await store.edit(args.path, args.oldText, args.newText, args.replaceAll)
			return {
				content: `Replaced ${result.replacements} occurrence(s) in "${result.name}" (${result.bytes} bytes)`,
				value: {
					path: result.name,
					bytes: result.bytes,
					lines: result.lines,
					replacements: result.replacements,
				},
			}
		},
	})
}

function deleteTool(store: VirtualFileStore): Tool {
	return tool({
		description: 'Delete a flat text file',
		inputSchema: fileDeleteInput,
		outputSchema: fileDeleteOutput,
		async execute(args) {
			await store.delete(args.path)
			return { content: `Deleted "${args.path}"`, value: { path: args.path } }
		},
	})
}

function renameTool(store: VirtualFileStore): Tool {
	return tool({
		description: 'Rename a flat text file; the target must not exist',
		inputSchema: fileRenameInput,
		outputSchema: fileRenameOutput,
		async execute(args) {
			await store.rename(args.from, args.to)
			return {
				content: `Renamed "${args.from}" to "${args.to}"`,
				value: { from: args.from, to: args.to },
			}
		},
	})
}

function grepTool(store: VirtualFileStore): Tool {
	return tool({
		description: 'Search flat file lines with a JavaScript regular expression',
		inputSchema: fileGrepInput,
		outputSchema: fileGrepOutput,
		readOnly: true,
		async execute(args) {
			let regex: RegExp
			try {
				regex = new RegExp(args.pattern, args.ignoreCase ? 'i' : '')
			} catch (error) {
				throw new ToolExecutionError(`Invalid regular expression: ${errorMessage(error)}`)
			}
			const files = args.path
				? { [args.path]: (await store.read(args.path)).content }
				: await store.readAll()
			const maxMatches = args.maxMatches ?? DEFAULT_GREP_MATCHES
			const matches: GrepMatch[] = []
			let truncated = false
			let exhausted = false
			for (const [path, content] of Object.entries(files)) {
				if (exhausted) break
				if (content === '') continue
				const lines = content.split('\n')
				for (let index = 0; index < lines.length; index += 1) {
					const line = lines[index] ?? ''
					if (!regex.test(line)) continue
					if (matches.length >= maxMatches) {
						truncated = true
						exhausted = true
						break
					}
					matches.push({ path, line: index + 1, text: truncateLine(line) })
				}
			}
			return {
				content:
					matches.length === 0
						? 'No matches'
						: matches.map((match) => `${match.path}:${match.line}: ${match.text}`).join('\n'),
				value: {
					matches: matches.map((match) => ({
						path: match.path,
						line: match.line,
						text: match.text,
					})),
					truncated,
				},
			}
		},
	})
}

function lsTool(store: VirtualFileStore): Tool {
	return tool({
		description: 'List flat files with byte and line counts',
		inputSchema: fileLsInput,
		outputSchema: fileLsOutput,
		readOnly: true,
		async execute() {
			const files = await store.list()
			return {
				content:
					files.length === 0
						? 'No files'
						: files
								.map((file) => {
									const lines = isTextMime(file.mime) ? `\t${file.lines} lines` : ''
									return `${file.name}\t${file.mime}\t${file.bytes} bytes${lines}`
								})
								.join('\n'),
				value: {
					files: files.map((file) => ({
						name: file.name,
						bytes: file.bytes,
						lines: file.lines,
						mime: file.mime,
					})),
				},
			}
		},
	})
}

function checkTool(store: VirtualFileStore, programGlobals: readonly string[]): Tool {
	return tool({
		description: 'Parse a stored JavaScript file as a run program without executing it',
		inputSchema: fileCheckInput,
		outputSchema: fileCheckOutput,
		readOnly: true,
		async execute(args) {
			const file = await store.read(args.path)
			if (file.bytes > PROGRAM_BYTES_LIMIT) {
				throw new ToolExecutionError(
					`File "${args.path}" is ${file.bytes} bytes; the limit is ${PROGRAM_BYTES_LIMIT} bytes`
				)
			}
			const error = checkProgramSyntax(file.content, programGlobals, { args: true })
			if (error) throw new ToolExecutionError(`Syntax error in "${args.path}": ${error}`)
			return { content: 'OK', value: { ok: true } }
		},
	})
}

function viewImageTool(store: VirtualFileStore, options: FileToolsOptions): Tool {
	return tool({
		description:
			'Attach a stored image so the model can see it on the next request; only images go here, text files use file_read',
		inputSchema: viewImageInput,
		outputSchema: viewImageOutput,
		readOnly: true,
		async execute(args) {
			const image = await store.readBinary(args.path)
			const attached = options.attachVisual?.(
				{
					url: `data:${image.mime};base64,${image.base64}`,
					mimeType: image.mime,
					...(image.width !== undefined ? { width: image.width } : {}),
					...(image.height !== undefined ? { height: image.height } : {}),
				},
				args.path
			) === true
			const value = {
				path: args.path,
				mime: image.mime,
				...(image.width !== undefined ? { width: image.width } : {}),
				...(image.height !== undefined ? { height: image.height } : {}),
				attached,
			}
			if (!attached) {
				return {
					content: `Cannot attach "${args.path}": the current model has no vision capability`,
					value,
				}
			}
			const size =
				image.width !== undefined && image.height !== undefined
					? `${image.width}×${image.height}, `
					: ''
			return {
				content: `Attached "${args.path}" (${size}${formatBytes(image.bytes)}) for the next request`,
				value,
			}
		},
	})
}

function formatBytes(bytes: number): string {
	return bytes >= 1024 ? `${Math.round(bytes / 1024)} KiB` : `${bytes} bytes`
}

export function createFileTools(
	store: VirtualFileStore,
	options: FileToolsOptions
): Record<FileToolName, Tool> {
	return {
		file_write: writeTool(store),
		file_read: readTool(store),
		file_edit: editTool(store),
		file_delete: deleteTool(store),
		file_rename: renameTool(store),
		file_grep: grepTool(store),
		file_ls: lsTool(store),
		file_check_js: checkTool(store, options.programGlobals),
		view_image: viewImageTool(store, options),
	}
}

function byteLength(text: string): number {
	return encoder.encode(text).length
}

function truncateLine(line: string): string {
	const chars = Array.from(line)
	return chars.length > MAX_GREP_LINE ? `${chars.slice(0, MAX_GREP_LINE).join('')}…` : line
}
