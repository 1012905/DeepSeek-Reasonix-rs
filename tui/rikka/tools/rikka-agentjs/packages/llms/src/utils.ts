/**
 * 工具 schema 转换、baseURL 归一与模型家族请求补丁
 */
import * as z from 'zod/v4'

import { LLMError, LLMErrorCode, errorMessage } from './errors'
import type { ToolSchema } from './types'

export interface ZodToolDefinition {
	description: string
	inputSchema: z.ZodType
}

/** 把 zod 入参 schema 投影为中立工具定义，wire 适配在请求构造时完成 */
export function zodToToolSchema(name: string, tool: ZodToolDefinition): ToolSchema {
	try {
		const parameters = z.toJSONSchema(tool.inputSchema, {
			target: 'openapi-3.0',
		}) as Record<string, unknown>
		delete parameters.$schema
		return { name, description: tool.description, parameters }
	} catch (error) {
		throw new LLMError(
			LLMErrorCode.CONFIG_ERROR,
			`Cannot convert tool "${name}" schema: ${errorMessage(error)}`,
			{ cause: error }
		)
	}
}

export function normalizeBaseURL(baseURL: string): string {
	const normalized = baseURL.trim().replace(/\/+$/, '')
	if (!normalized) {
		throw new LLMError(LLMErrorCode.CONFIG_ERROR, 'LLM config requires a non-empty baseURL')
	}
	return normalized
}

/**
 * 归一模型名，便于同一模型的多种写法命中同一补丁
 *
 * 例如 `openai/gpt-5.2-chat`、`GPT-5_2` 都归一为 `gpt-52`
 */
export function normalizeModelName(modelName: string): string {
	let normalized = modelName.toLowerCase()
	if (normalized.includes('/')) normalized = normalized.split('/')[1]
	return normalized.replace(/[_.]/g, '')
}

export function getProvider(baseURL?: string): 'openrouter' | undefined {
	if (!baseURL) return undefined
	try {
		const hostname = new URL(baseURL).hostname
		return hostname === 'openrouter.ai' ? 'openrouter' : undefined
	} catch {
		return undefined
	}
}

/**
 * 按模型家族补最小请求差异，不覆盖宿主显式给出的参数
 *
 * - 不写任何思考字段：思考档位由宿主通过 `reasoning` 直传 `reasoning_effort`
 * - 只保留与思考无关的工具调用协议适配
 * - 不设置 temperature：生成参数只由请求级 `generation` 显式给出
 */
export function modelPatch(body: Record<string, any>, baseURL?: string): Record<string, any> {
	const model: string = body.model || ''
	if (!model) return body

	const provider = getProvider(baseURL)
	const modelName = normalizeModelName(model)

	if (modelName.startsWith('qwen')) {
		if (provider === 'openrouter' && modelName.startsWith('qwen38-max')) {
			// OpenRouter 强制该端点开启思考，且 Qwen 在思考模式下拒绝 tool_choice
			delete body.tool_choice
		}
	}

	if (modelName.startsWith('deepseek')) {
		// DeepSeek 缺省开启思考，思考模式不支持 required 与命名工具选择
		delete body.tool_choice
	}

	if (modelName.startsWith('claude')) {
		if (/opus|sonnet|haiku/.test(modelName)) {
			if (provider !== 'openrouter') {
				if (body.tool_choice === 'required') {
					body.tool_choice = { type: 'any' }
				} else if (body.tool_choice?.function?.name) {
					body.tool_choice = { type: 'tool', name: body.tool_choice.function.name }
				}
			}
		} else {
			// Fable / Mythos 始终思考，不接受 tool_choice
			delete body.tool_choice
		}
	}

	if (modelName.startsWith('kimi')) {
		if (modelName.startsWith('kimi-k3')) {
			// Kimi K3 始终思考，且思考模式拒绝命名工具选择
			delete body.parallel_tool_calls
			if (body.tool_choice?.function?.name) body.tool_choice = 'required'
		}
	}

	if (modelName.startsWith('minimax')) {
		delete body.parallel_tool_calls
	}

	return body
}
