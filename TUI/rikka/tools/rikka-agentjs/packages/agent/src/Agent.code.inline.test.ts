import { InlineCodeRuntime } from '@rikka-agentjs/code-runtime'
import { describe, expect, it } from 'vitest'
import * as z from 'zod/v4'

import { Agent } from './Agent'
import { callTool, createTestLLM } from './testing/mock'
import { tool } from './tools/registry'
import type { AgentMessage } from './types'

function toolMessages(agent: Agent): Extract<AgentMessage, { role: 'tool' }>[] {
	return agent.snapshot.messages.filter(
		(message): message is Extract<AgentMessage, { role: 'tool' }> => message.role === 'tool'
	)
}

describe('code presentation with InlineCodeRuntime', () => {
	it('runs nested tools across steps and surfaces ToolCallError', async () => {
		const echo = tool({
			description: 'Echo a value',
			inputSchema: z.object({ text: z.string() }),
			outputSchema: z.object({ echoed: z.string() }),
			execute: async ({ text }) => ({ value: { echoed: text } }),
		})
		const fail = tool({
			description: 'Always fails',
			inputSchema: z.object({}),
			execute: async () => {
				throw new Error('boom')
			},
		})
		const { llm, bodies } = createTestLLM([
			{
				toolCalls: [
					callTool(
						'run_code',
						{
							code: `const a = await tools.echo({ text: 'a' })
const b = await tools.echo({ text: 'b' })
inspect([a, b])`,
							description: 'echo twice',
						},
						'call_1'
					),
				],
			},
			{
				toolCalls: [
					callTool(
						'run_code',
						{
							code: `try {
	await tools.fail({})
} catch (error) {
	inspect(error instanceof ToolCallError, error.toolName)
}`,
							description: 'handle failure',
						},
						'call_2'
					),
				],
			},
			{ content: 'done' },
		])
		const agent = new Agent({
			llm,
			stream: false,
			presentation: 'code',
			codeRuntime: new InlineCodeRuntime(),
			tools: { echo, fail },
		})
		const nested: string[] = []
		agent.on('toolcall', (event) => nested.push(`${event.name}:${event.nested}`))

		const result = await agent.send('go')

		expect(result.message).toBe('done')
		expect(toolMessages(agent).map((message) => message.content)).toEqual([
			'[{"echoed":"a"},{"echoed":"b"}]',
			'true tools.fail',
		])
		expect(toolMessages(agent).every((message) => message.isError !== true)).toBe(true)
		expect(nested).toEqual([
			'run_code:false',
			'tools.echo:true',
			'tools.echo:true',
			'run_code:false',
			'tools.fail:true',
		])
		const wireTools = bodies[0].tools as { function: { name: string } }[]
		expect(wireTools.map((schema) => schema.function.name)).toEqual(['run_code'])
	})
})
