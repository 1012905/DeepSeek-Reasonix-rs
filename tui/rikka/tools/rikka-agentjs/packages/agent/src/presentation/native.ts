/**
 * native 呈现：向模型投影全部工具 schema
 */
import type { ToolSchema } from '@rikka-agentjs/llms'

import type { ToolRegistry } from '../tools/registry'

export function nativeToolSchemas(registry: ToolRegistry): ToolSchema[] {
	return registry.schemas()
}
