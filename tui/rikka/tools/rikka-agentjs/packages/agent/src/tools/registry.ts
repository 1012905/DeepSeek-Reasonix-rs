/**
 * 工具注册表：重名检测、稳定排序与 schema 投影
 */
import { zodToToolSchema, type ToolSchema } from '@rikka-agentjs/llms'

import { AgentError } from '../errors'
import type { Tool } from '../types'

/** 身份函数，仅用于保留入参类型推断 */
export function tool<T>(definition: Tool<T>): Tool<T> {
	return definition
}

export class ToolRegistry {
	private readonly tools = new Map<string, Tool>()
	private schemasCache: ToolSchema[] | undefined

	register(name: string, definition: Tool): void {
		if (this.tools.has(name)) {
			throw new AgentError(`Duplicate tool name "${name}"`)
		}
		this.tools.set(name, definition)
		this.schemasCache = undefined
	}

	has(name: string): boolean {
		return this.tools.has(name)
	}

	get(name: string): Tool | undefined {
		return this.tools.get(name)
	}

	get size(): number {
		return this.tools.size
	}

	/** 按名称排序，保证 SDK 与 wire 上的字节稳定 */
	names(): string[] {
		return [...this.tools.keys()].sort()
	}

	schemas(): ToolSchema[] {
		if (!this.schemasCache) {
			this.schemasCache = this.names().map((name) =>
				zodToToolSchema(name, this.tools.get(name)!)
			)
		}
		return this.schemasCache
	}
}
