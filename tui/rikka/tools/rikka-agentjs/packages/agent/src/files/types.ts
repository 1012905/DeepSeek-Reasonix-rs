/**
 * 虚拟文件：配置、持久化适配器与文件元信息
 */

/** 文本文件的默认 mime；图片等其余类型由写入方给出 */
export const TEXT_MIME = 'text/plain'

export const FILE_TOOL_NAMES = [
	'file_write',
	'file_read',
	'file_edit',
	'file_delete',
	'file_rename',
	'file_grep',
	'file_ls',
	'file_check_js',
	'view_image',
] as const

export type FileToolName = (typeof FILE_TOOL_NAMES)[number]

/** 一件存档：content 对文本是原文，对二进制是裸 base64 */
export interface StoredVirtualFile {
	content: string
	mime: string
	width?: number
	height?: number
}

export interface VirtualFileStorage {
	load(): Record<string, StoredVirtualFile> | Promise<Record<string, StoredVirtualFile>>
	save(files: Readonly<Record<string, StoredVirtualFile>>): void | Promise<void>
}

export interface VirtualFilesConfig {
	/** 不传时为纯内存；每个 Agent 一份 */
	storage?: VirtualFileStorage
	/** 单文件 UTF-8 字节上限，默认 10 MiB */
	maxFileBytes?: number
	/** 二进制单文件上限，默认与 maxFileBytes 相同 */
	maxBinaryBytes?: number
	/** 文件数量上限，默认 100 */
	maxFiles?: number
	/** 文本与二进制的合计字节上限，默认 500 MiB */
	maxTotalBytes?: number
}

export interface VirtualFileInfo {
	name: string
	bytes: number
	lines: number
}

/** 列表项：比基础元信息多一个类型，供 file_ls 与图片识别 */
export interface VirtualFileSummary extends VirtualFileInfo {
	mime: string
}

export interface VirtualFileRead extends VirtualFileInfo {
	content: string
}

export interface VirtualFileWriteResult extends VirtualFileInfo {
	created: boolean
}

export interface VirtualFileEditResult extends VirtualFileInfo {
	replacements: number
}

export interface VirtualBinaryWriteMeta {
	mime: string
	width?: number
	height?: number
}

export interface VirtualFileBinaryRead {
	name: string
	base64: string
	mime: string
	bytes: number
	width?: number
	height?: number
}

export interface VirtualFileBinaryWriteResult extends VirtualFileSummary {
	created: boolean
}

export const isTextMime = (mime: string): boolean => mime.startsWith('text/')
