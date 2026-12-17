import * as z from 'zod/v4'
import { describe, expect, it, vi } from 'vitest'

import type { Tool } from '../types'
import { ToolExecutionError, executeToolCall } from './execute'
import { ToolRegistry } from './registry'

function makeRegistry(tools: Record<string, Tool> = {}): ToolRegistry {
	const registry = new ToolRegistry()
	for (const [name, definition] of Object.entries(tools)) registry.register(name, definition)
	return registry
}

const signal = new AbortController().signal

const echo = {
	description: 'Echo text',
	inputSchema: z.object({ text: z.string() }),
	execute: vi.fn(async ({ text }: { text: string }) => ({ content: `echo:${text}` })),
} satisfies Tool<{ text: string }>

function baseTools(): Record<string, Tool> {
	return { echo }
}

describe('executeToolCall', () => {
	it('reports unknown tools as error results', async () => {
		const result = await executeToolCall(
			makeRegistry(),
			{ id: 'c1', name: 'missing', arguments: '{}' },
			{ signal }
		)
		expect(result).toMatchObject({ isError: true, content: 'Unknown tool "missing"' })
	})

	it('rejects malformed JSON arguments', async () => {
		const execute = vi.fn()
		const result = await executeToolCall(
			makeRegistry({ echo: { ...echo, execute } }),
			{ id: 'c1', name: 'echo', arguments: '{oops' },
			{ signal }
		)
		expect(result.isError).toBe(true)
		expect(result.content).toContain('Invalid JSON arguments for tool "echo"')
		expect(execute).not.toHaveBeenCalled()
	})

	it('rejects arguments that fail zod validation', async () => {
		const execute = vi.fn()
		const result = await executeToolCall(
			makeRegistry({ echo: { ...echo, execute } }),
			{ id: 'c1', name: 'echo', arguments: '{"text":1}' },
			{ signal }
		)
		expect(result.isError).toBe(true)
		expect(result.content).toContain('Invalid arguments for tool "echo"')
		expect(result.content).toContain('text')
		expect(execute).not.toHaveBeenCalled()
	})

	it('runs a valid call and returns content', async () => {
		const execute = vi.fn(async ({ text }: { text: string }) => ({ content: `echo:${text}` }))
		const result = await executeToolCall(
			makeRegistry({ echo: { ...echo, execute } }),
			{ id: 'c1', name: 'echo', arguments: '{"text":"hi"}' },
			{ signal }
		)
		expect(result).toMatchObject({
			id: 'c1',
			name: 'echo',
			arguments: { text: 'hi' },
			content: 'echo:hi',
			isError: false,
		})
		expect(execute).toHaveBeenCalledWith({ text: 'hi' }, { signal, callId: 'c1' })
	})

	it('serializes value when content is missing', async () => {
		const result = await executeToolCall(
			makeRegistry({ echo: { ...echo, execute: async () => ({ value: { ok: true } }) } }),
			{ id: 'c1', name: 'echo', arguments: '{"text":"hi"}' },
			{ signal }
		)
		expect(result.content).toBe('{"ok":true}')
		expect(result.value).toEqual({ ok: true })
	})

	it('turns thrown errors into error results', async () => {
		const result = await executeToolCall(
			makeRegistry({
				echo: {
					...echo,
					execute: async () => {
						throw new Error('boom')
					},
				},
			}),
			{ id: 'c1', name: 'echo', arguments: '{"text":"hi"}' },
			{ signal }
		)
		expect(result).toMatchObject({
			isError: true,
			content: 'Tool "echo" failed: boom',
		})
	})

	it('keeps ToolExecutionError content as-is', async () => {
		const result = await executeToolCall(
			makeRegistry({
				echo: {
					...echo,
					execute: async () => {
						throw new ToolExecutionError('custom failure')
					},
				},
			}),
			{ id: 'c1', name: 'echo', arguments: '{"text":"hi"}' },
			{ signal }
		)
		expect(result).toMatchObject({ isError: true, content: 'custom failure' })
	})

	it('treats empty arguments as an empty object', async () => {
		const execute = vi.fn(async () => ({ content: 'ok' }))
		const result = await executeToolCall(
			makeRegistry({
				ping: { description: 'Ping', inputSchema: z.object({}), execute },
			}),
			{ id: 'c1', name: 'ping', arguments: '' },
			{ signal }
		)
		expect(result.isError).toBe(false)
		expect(execute).toHaveBeenCalledWith({}, { signal, callId: 'c1' })
	})
})

describe('approval', () => {
	const remove = {
		description: 'Remove a record',
		inputSchema: z.object({ id: z.string() }),
		destructive: true,
		execute: vi.fn(async () => ({ content: 'removed' })),
	} satisfies Tool<{ id: string }>

	it('executes destructive tools when no approve callback is provided', async () => {
		const execute = vi.fn(async () => ({ content: 'removed' }))
		const result = await executeToolCall(
			makeRegistry({ remove: { ...remove, execute } }),
			{ id: 'c1', name: 'remove', arguments: '{"id":"1"}' },
			{ signal }
		)
		expect(result.isError).toBe(false)
		expect(execute).toHaveBeenCalledOnce()
	})

	it('returns a denial result without executing', async () => {
		const execute = vi.fn()
		const approve = vi.fn(async () => false)
		const result = await executeToolCall(
			makeRegistry({ remove: { ...remove, execute } }),
			{ id: 'c1', name: 'remove', arguments: '{"id":"1"}' },
			{ signal, approve }
		)
		expect(result).toMatchObject({ isError: true, content: 'User denied execution' })
		expect(approve).toHaveBeenCalledWith({
			id: 'c1',
			tool: 'remove',
			args: { id: '1' },
			description: 'Remove a record',
		})
		expect(execute).not.toHaveBeenCalled()
	})

	it('executes after approval', async () => {
		const execute = vi.fn(async () => ({ content: 'removed' }))
		const result = await executeToolCall(
			makeRegistry({ remove: { ...remove, execute } }),
			{ id: 'c1', name: 'remove', arguments: '{"id":"1"}' },
			{ signal, approve: async () => true }
		)
		expect(result.isError).toBe(false)
		expect(execute).toHaveBeenCalledOnce()
	})

	it('turns approval callback failures into error results', async () => {
		const execute = vi.fn()
		const result = await executeToolCall(
			makeRegistry({ remove: { ...remove, execute } }),
			{ id: 'c1', name: 'remove', arguments: '{"id":"1"}' },
			{
				signal,
				approve: async () => {
					throw new Error('nope')
				},
			}
		)
		expect(result).toMatchObject({
			isError: true,
			content: 'Approval failed for tool "remove": nope',
		})
		expect(execute).not.toHaveBeenCalled()
	})

	it('rejects when the signal is already aborted', async () => {
		const controller = new AbortController()
		controller.abort()
		await expect(
			executeToolCall(
				makeRegistry({ remove }),
				{ id: 'c1', name: 'remove', arguments: '{"id":"1"}' },
				{ signal: controller.signal, approve: async () => true }
			)
		).rejects.toMatchObject({ name: 'AbortError' })
	})
})
