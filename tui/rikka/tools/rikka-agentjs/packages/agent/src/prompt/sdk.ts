/**
 * code mode SDK 生成：工具 schema → TypeScript 声明，名称排序保证字节稳定
 */
import { zodToToolSchema } from '@rikka-agentjs/llms'
import * as z from 'zod/v4'

import type { CodeApiEntry, CodeApiNamespaceNode, CodeApiRegistry } from '../code-apis'
import { AgentError } from '../errors'
import { RUN_CODE_TOOL } from '../presentation/code'
import type { ToolRegistry } from '../tools/registry'
import type { Tool } from '../types'
import { errorMessage } from '../utils'
import CODE_MODE_PROMPT from './code-mode.md?raw'
import VIRTUAL_FILES_PROMPT from './virtual-files.md?raw'

type JsonSchema = Record<string, any>

const INDENT = '\t'
const MAX_SCHEMA_DEPTH = 8

/** 正文在 code-mode.md，构建时按原样内联 */
const CODE_SDK_INSTRUCTIONS = CODE_MODE_PROMPT.trim()

/** 正文在 virtual-files.md，构建时按原样内联 */
const VIRTUAL_FILES_INSTRUCTIONS = VIRTUAL_FILES_PROMPT.trim()

/** 开启 codeCallOutput 时补一句，说明成功调用自己会写一行 */
const CALL_OUTPUT_INSTRUCTIONS =
	'Each successful call appends `name: ok` to the output on its own; returned values still need inspect(...) to reach the conversation.'

export interface CodeSdkOptions {
	/** 只出现在 wire 上、不进入程序声明的工具名 */
	wireOnlyTools?: Iterable<string>
	/** 是否启用虚拟文件说明；文件工具声明仍来自 registry */
	files?: boolean
	/** 成功调用是否自带 `全名: ok` 输出 */
	callOutput?: boolean
}

export function buildCodeSdkPrompt(
	registry: ToolRegistry,
	codeApis?: CodeApiRegistry,
	options: CodeSdkOptions = {}
): string {
	const wireOnlyTools = new Set([RUN_CODE_TOOL, ...(options.wireOnlyTools ?? [])])
	const files = options.files === true
	const signatures = registry
		.names()
		.filter((name) => !wireOnlyTools.has(name))
		.map((name) => buildSignature(name, registry.get(name)!))

	const declarations: string[] = []
	if (signatures.length > 0) {
		declarations.push(`declare const tools: {\n${signatures.join('\n')}\n}`)
	}
	for (const root of codeApis?.tree() ?? []) {
		if (!hasMethods(root)) continue
		const lines: string[] = []
		if (root.description) lines.push(`/** ${commentText(root.description)} */`)
		lines.push(`declare const ${propertyKey(root.name)}: ${renderNamespace(root, 0)}`)
		declarations.push(lines.join('\n'))
	}
	declarations.push('declare function inspect(...values: unknown[]): void')
	if (files) {
		declarations.push(
			'/** Provided only to programs started by run; run_code programs have no args */\ndeclare const args: unknown'
		)
	}
	declarations.push(`declare class ToolCallError extends Error {\n${INDENT}readonly toolName: string\n}`)
	const instructions = [
		CODE_SDK_INSTRUCTIONS,
		...(files ? [VIRTUAL_FILES_INSTRUCTIONS] : []),
		...(options.callOutput === true ? [CALL_OUTPUT_INSTRUCTIONS] : []),
	].join('\n\n')
	return `${instructions}\n\n\`\`\`ts\n${declarations.join('\n\n')}\n\`\`\``
}

/** 空命名空间在运行时不存在，不生成声明 */
function hasMethods(node: CodeApiNamespaceNode): boolean {
	return node.methods.length > 0 || node.namespaces.some(hasMethods)
}

function renderNamespace(node: CodeApiNamespaceNode, depth: number): string {
	const indent = INDENT.repeat(depth + 1)
	const closing = INDENT.repeat(depth)
	const lines: string[] = []
	for (const method of node.methods) {
		lines.push(...buildApiSignature(method, depth + 1))
	}
	for (const child of node.namespaces) {
		if (!hasMethods(child)) continue
		if (child.description) {
			lines.push(`${indent}/** ${commentText(child.description)} */`)
		}
		lines.push(`${indent}${propertyKey(child.name)}: ${renderNamespace(child, depth + 1)}`)
	}
	return lines.length > 0 ? `{\n${lines.join('\n')}\n${closing}}` : '{}'
}

function buildApiSignature(entry: CodeApiEntry, depth: number): string[] {
	const argsSchema = jsonSchemaOf(entry.inputSchema)
	const indent = INDENT.repeat(depth)
	const key = propertyKey(entry.name.slice(entry.name.lastIndexOf('.') + 1))
	const outputSchema = entry.outputSchema ? jsonSchemaOf(entry.outputSchema) : null
	const output = outputSchema ? renderType(outputSchema, outputSchema, 1) : 'unknown'
	const signature = isEmptyArgs(argsSchema)
		? `${key}(): Promise<${output}>`
		: `${key}(args: ${renderType(argsSchema, argsSchema, depth)}): Promise<${output}>`
	const lines: string[] = []
	if (entry.description) lines.push(`${indent}/** ${commentText(entry.description)} */`)
	lines.push(`${indent}${signature}`)
	return lines
}

function isEmptyArgs(schema: JsonSchema): boolean {
	if (schema.type !== 'object') return false
	const properties = schema.properties
	if (properties && typeof properties === 'object' && Object.keys(properties).length > 0) {
		return false
	}
	const required = schema.required
	return !Array.isArray(required) || required.length === 0
}

function buildSignature(name: string, definition: Tool): string {
	const argsSchema = jsonSchemaOf(definition.inputSchema)
	const argsType = renderType(argsSchema, argsSchema, 1)
	const outputType = definition.outputSchema
		? (() => {
				const outputSchema = jsonSchemaOf(definition.outputSchema!)
				return renderType(outputSchema, outputSchema, 1)
			})()
		: 'unknown'
	return `${INDENT}/** ${commentText(definition.description)} */\n${INDENT}${propertyKey(name)}(args: ${argsType}): Promise<${outputType}>`
}

function jsonSchemaOf(schema: z.ZodType): JsonSchema {
	try {
		// 与 wire schema 使用同一投影目标，避免两处类型不一致
		return zodToToolSchema('schema', { description: '', inputSchema: schema })
			.parameters as JsonSchema
	} catch (error) {
		throw new AgentError(`Cannot render tool schema: ${errorMessage(error)}`)
	}
}

function commentText(text: string): string {
	return text.replace(/\s+/g, ' ').replace(/\*\//g, '*\\/').trim()
}

function propertyKey(name: string): string {
	return /^[A-Za-z_$][A-Za-z0-9_$]*$/.test(name) ? name : JSON.stringify(name)
}

function unique(values: string[]): string[] {
	return [...new Set(values)]
}

function renderType(schema: unknown, root: JsonSchema, depth: number): string {
	if (!schema || typeof schema !== 'object') return 'unknown'
	if (depth > MAX_SCHEMA_DEPTH) return 'unknown'

	const node = schema as JsonSchema
	if (typeof node.$ref === 'string') {
		const target = resolveRef(node.$ref, root)
		return target ? renderType(target, root, depth + 1) : 'unknown'
	}

	const composites = node.anyOf ?? node.oneOf
	if (Array.isArray(composites)) {
		const rendered = unique(composites.map((item) => renderType(item, root, depth)))
		return rendered.length > 0 ? rendered.join(' | ') : 'unknown'
	}
	if (Array.isArray(node.allOf)) {
		const rendered = node.allOf.map((item) => renderType(item, root, depth))
		return rendered.length > 0 ? rendered.join(' & ') : 'unknown'
	}

	if (Array.isArray(node.enum)) {
		const literals = node.enum.map((value: unknown) => JSON.stringify(value))
		if (node.nullable === true) literals.push('null')
		return literals.length > 0 ? literals.join(' | ') : 'unknown'
	}

	const types = Array.isArray(node.type) ? node.type : node.type ? [node.type] : []
	let base: string
	if (types.length > 1) {
		base = unique(types.map((type) => baseType(String(type), node, root, depth))).join(' | ')
	} else if (types.length === 1) {
		base = baseType(String(types[0]), node, root, depth)
	} else if (node.properties || node.additionalProperties) {
		base = renderObject(node, root, depth)
	} else {
		base = 'unknown'
	}

	return node.nullable === true && base !== 'null' ? `${base} | null` : base
}

function baseType(type: string, node: JsonSchema, root: JsonSchema, depth: number): string {
	switch (type) {
		case 'string':
			return 'string'
		case 'number':
		case 'integer':
			return 'number'
		case 'boolean':
			return 'boolean'
		case 'null':
			return 'null'
		case 'array':
			return renderArray(node, root, depth)
		case 'object':
			return renderObject(node, root, depth)
		default:
			return 'unknown'
	}
}

function renderArray(node: JsonSchema, root: JsonSchema, depth: number): string {
	const items = node.items
	if (Array.isArray(items)) {
		return `[${items.map((item) => renderType(item, root, depth)).join(', ')}]`
	}
	if (items) {
		const rendered = renderType(items, root, depth)
		return rendered.includes(' | ') ? `(${rendered})[]` : `${rendered}[]`
	}
	return 'unknown[]'
}

function renderObject(node: JsonSchema, root: JsonSchema, depth: number): string {
	const properties = node.properties
	if (!properties || typeof properties !== 'object' || Object.keys(properties).length === 0) {
		const additional = node.additionalProperties
		if (additional && typeof additional === 'object') {
			return `Record<string, ${renderType(additional, root, depth)}>`
		}
		return 'Record<string, unknown>'
	}

	const required = new Set<string>(Array.isArray(node.required) ? node.required : [])
	const indent = INDENT.repeat(depth + 1)
	const closing = INDENT.repeat(depth)
	const lines = Object.entries(properties as Record<string, unknown>).map(([key, value]) => {
		const optional = required.has(key) ? '' : '?'
		return `${indent}${propertyKey(key)}${optional}: ${renderType(value, root, depth + 1)}`
	})
	return `{\n${lines.join('\n')}\n${closing}}`
}

function resolveRef(ref: string, root: JsonSchema): unknown {
	if (!ref.startsWith('#/')) return undefined
	let current: any = root
	for (const segment of ref.slice(2).split('/')) {
		if (!current || typeof current !== 'object') return undefined
		const key = segment.replace(/~1/g, '/').replace(/~0/g, '~')
		current = current[key]
	}
	return current
}
