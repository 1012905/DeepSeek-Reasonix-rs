/**
 * code 命名空间注册表：名称校验、稳定排序与全名索引
 */
import { isValidBindingRootName, isValidBindingSegment } from '@rikka-agentjs/code-runtime'
import type * as z from 'zod/v4'

import { AgentError } from './errors'
import type { CodeApiNamespace, JsonValue, ToolContext } from './types'

const IDENTIFIER = /^[A-Za-z_$][A-Za-z0-9_$]*$/
/** agent 专用的根名；其余程序参数占用名由 code-runtime 统一校验 */
const RESERVED_ROOTS = new Set(['tools'])

export interface CodeApiEntry {
	name: string
	description: string
	inputSchema: z.ZodType
	outputSchema?: z.ZodType
	execute(args: unknown, ctx: ToolContext): Promise<JsonValue>
}

export interface CodeApiNamespaceNode {
	name: string
	description?: string
	methods: readonly CodeApiEntry[]
	namespaces: readonly CodeApiNamespaceNode[]
}

export class CodeApiRegistry {
	private readonly methodsByName = new Map<string, CodeApiEntry>()
	private readonly roots: readonly CodeApiNamespaceNode[]

	constructor(namespaces: readonly CodeApiNamespace[] = []) {
		const roots: CodeApiNamespaceNode[] = []
		const seen = new Set<string>()
		for (const namespace of namespaces) {
			if (seen.has(namespace.name)) {
				throw new AgentError(`Duplicate code API namespace "${namespace.name}"`)
			}
			seen.add(namespace.name)
			roots.push(this.build(namespace, [], true))
		}
		roots.sort((left, right) => left.name.localeCompare(right.name))
		this.roots = Object.freeze(roots)
	}

	get(name: string): CodeApiEntry | undefined {
		return this.methodsByName.get(name)
	}

	/** 全名列表，按名称排序 */
	names(): string[] {
		return [...this.methodsByName.keys()].sort()
	}

	rootNames(): string[] {
		return this.roots.map((root) => root.name)
	}

	tree(): readonly CodeApiNamespaceNode[] {
		return this.roots
	}

	private build(
		namespace: CodeApiNamespace,
		parentPath: string[],
		isRoot: boolean
	): CodeApiNamespaceNode {
		assertName(namespace.name, isRoot)
		const path = [...parentPath, namespace.name]
		const used = new Set<string>()
		const methods: CodeApiEntry[] = []
		for (const [methodName, method] of Object.entries(namespace.methods ?? {})) {
			assertName(methodName, false)
			if (used.has(methodName)) {
				throw new AgentError(`Duplicate code API name "${[...path, methodName].join('.')}"`)
			}
			used.add(methodName)
			const fullName = [...path, methodName].join('.')
			const entry: CodeApiEntry = {
				name: fullName,
				description: method.description,
				inputSchema: method.inputSchema,
				...(method.outputSchema ? { outputSchema: method.outputSchema } : {}),
				execute: (args, ctx) => method.execute(args, ctx),
			}
			this.methodsByName.set(fullName, entry)
			methods.push(entry)
		}
		methods.sort((left, right) => left.name.localeCompare(right.name))

		const namespaces: CodeApiNamespaceNode[] = []
		for (const child of namespace.namespaces ?? []) {
			if (used.has(child.name)) {
				throw new AgentError(`Duplicate code API namespace "${[...path, child.name].join('.')}"`)
			}
			used.add(child.name)
			namespaces.push(this.build(child, path, false))
		}
		namespaces.sort((left, right) => left.name.localeCompare(right.name))

		return Object.freeze({
			name: namespace.name,
			...(namespace.description ? { description: namespace.description } : {}),
			methods: Object.freeze(methods),
			namespaces: Object.freeze(namespaces),
		})
	}
}

function assertName(name: string, isRoot: boolean): void {
	if (isRoot) {
		if (RESERVED_ROOTS.has(name)) {
			throw new AgentError(`Code API namespace "${name}" is reserved`)
		}
		if (!isValidBindingRootName(name)) {
			throw new AgentError(`Invalid code API namespace "${name}"`)
		}
		return
	}
	if (!IDENTIFIER.test(name) || !isValidBindingSegment(name)) {
		throw new AgentError(`Invalid code API method "${name}"`)
	}
}
