import { describe, expect, it, vi } from 'vitest'

import { InlineCodeRuntime } from './inline'
import {
	DEFAULT_MAX_OUTPUT_BYTES,
	DEFAULT_MAX_TOOL_CALLS,
	DEFAULT_MAX_VALUE_BYTES,
	DEFAULT_TIMEOUT_MS,
	PROGRAM_BYTES_LIMIT,
} from './sandbox'
import type { CodeBindingFunction, JsonValue } from './types'

function emptyBindings() {
	return { tools: Object.create(null) as Record<string, CodeBindingFunction> }
}

describe('InlineCodeRuntime', () => {
	it('reports resolved default constraints', () => {
		const runtime = new InlineCodeRuntime()

		expect(runtime.constraints).toEqual({
			timeoutMs: DEFAULT_TIMEOUT_MS,
			maxProgramBytes: PROGRAM_BYTES_LIMIT,
			limits: {
				maxToolCalls: DEFAULT_MAX_TOOL_CALLS,
				maxOutputBytes: DEFAULT_MAX_OUTPUT_BYTES,
				maxValueBytes: DEFAULT_MAX_VALUE_BYTES,
			},
		})
	})

	it('reports explicit constraints with remaining defaults', () => {
		const runtime = new InlineCodeRuntime({
			timeoutMs: 5_000,
			limits: { maxToolCalls: 10 },
		})

		expect(runtime.constraints).toEqual({
			timeoutMs: 5_000,
			maxProgramBytes: PROGRAM_BYTES_LIMIT,
			limits: {
				maxToolCalls: 10,
				maxOutputBytes: DEFAULT_MAX_OUTPUT_BYTES,
				maxValueBytes: DEFAULT_MAX_VALUE_BYTES,
			},
		})
	})

	it('passes args to the program', async () => {
		const runtime = new InlineCodeRuntime()
		const result = await runtime.run({
			program: 'return { value: args.value }',
			bindings: emptyBindings(),
			args: { value: 9 },
		})

		expect(result.value).toEqual({ value: 9 })
		expect(result.error).toBeUndefined()
	})

	it('does not inject args when omitted', async () => {
		const runtime = new InlineCodeRuntime()
		const result = await runtime.run({
			program: 'let args = 1\nreturn args',
			bindings: emptyBindings(),
		})

		expect(result.value).toBe(1)
		expect(result.error).toBeUndefined()
	})

	it('reports args binding conflicts as sandbox-unavailable', async () => {
		const runtime = new InlineCodeRuntime()
		const result = await runtime.run({
			program: 'return 1',
			bindings: { args: { echo: async () => 1 } },
			args: { value: 1 },
		})

		expect(result.error).toMatchObject({ kind: 'sandbox-unavailable' })
		expect(result.error?.message).toContain('args')
	})

	it('runs host tools and exposes tool results to the program', async () => {
		const runtime = new InlineCodeRuntime()
		const echo = vi.fn(async (args: unknown): Promise<JsonValue> => {
			const { text } = args as { text: string }
			return { echoed: text }
		})
		const result = await runtime.run({
			program: "const value = await tools.echo({ text: 'hi' })\ninspect(value)\nreturn value",
			bindings: { tools: { echo } },
		})

		expect(echo).toHaveBeenCalledWith({ text: 'hi' })
		expect(result.value).toEqual({ echoed: 'hi' })
		expect(result.output).toEqual([{ type: 'text', text: '{"echoed":"hi"}' }])
		expect(result.error).toBeUndefined()
	})

	it('exposes nested namespaces to the program', async () => {
		const runtime = new InlineCodeRuntime()
		const get = vi.fn(async (): Promise<JsonValue> => ({ cols: 120, rows: 30 }))
		const result = await runtime.run({
			program: `const canvas = await termgrid.canvas.get()
inspect(canvas.cols)
return canvas`,
			bindings: { termgrid: { canvas: { get } } },
		})

		expect(get).toHaveBeenCalledWith(undefined)
		expect(result.value).toEqual({ cols: 120, rows: 30 })
		expect(result.output).toEqual([{ type: 'text', text: '120' }])
		expect(result.error).toBeUndefined()
	})

	it('reports the full binding name on failures', async () => {
		const runtime = new InlineCodeRuntime()
		const result = await runtime.run({
			program: `try {
				await termgrid.canvas.fail()
			} catch (error) {
				inspect(error.toolName)
			}`,
			bindings: {
				termgrid: {
					canvas: {
						fail: async () => {
							throw new Error('boom')
						},
					},
				},
			},
		})

		expect(result.output).toEqual([{ type: 'text', text: 'termgrid.canvas.fail' }])
		expect(result.error).toBeUndefined()
	})

	it('rejects reserved binding namespaces', async () => {
		const runtime = new InlineCodeRuntime()
		const result = await runtime.run({
			program: 'return 1',
			bindings: { inspect: {} },
		})

		expect(result.error).toMatchObject({ kind: 'sandbox-unavailable' })
	})

	it('turns rejected tools into ToolCallError for the program', async () => {
		const runtime = new InlineCodeRuntime()
		const result = await runtime.run({
			program: `try {
				await tools.fail({})
			} catch (error) {
				inspect(error instanceof ToolCallError, error.toolName, error.message)
			}`,
			bindings: {
				tools: {
					fail: async () => {
						throw new Error('boom')
					},
				},
			},
		})

		expect(result.output).toEqual([{ type: 'text', text: 'true tools.fail boom' }])
		expect(result.error).toBeUndefined()
	})

	it('returns abort before starting work when the signal is already aborted', async () => {
		const runtime = new InlineCodeRuntime()
		const controller = new AbortController()
		controller.abort()
		const result = await runtime.run({
			program: 'return 1',
			bindings: emptyBindings(),
			signal: controller.signal,
		})

		expect(result.error).toMatchObject({ kind: 'abort' })
		expect(result.output).toEqual([])
	})

	it('aborts while a tool call is pending', async () => {
		const runtime = new InlineCodeRuntime()
		let release!: (value: JsonValue) => void
		const wait = vi.fn(
			() =>
				new Promise<JsonValue>((resolve) => {
					release = resolve
				})
		)
		const controller = new AbortController()
		const run = runtime.run({
			program: 'return await tools.wait()',
			bindings: { tools: { wait } },
			signal: controller.signal,
		})
		await vi.waitFor(() => expect(wait).toHaveBeenCalled())
		controller.abort()
		const result = await run

		expect(result.error).toMatchObject({ kind: 'abort' })
		release('late')
	})

	it('pauses the timeout while a tool call is pending', async () => {
		vi.useFakeTimers()
		try {
			const runtime = new InlineCodeRuntime({ timeoutMs: 500 })
			let release!: (value: JsonValue) => void
			const wait = vi.fn(
				() =>
					new Promise<JsonValue>((resolve) => {
						release = resolve
					})
			)
			let settled = false
			const run = runtime.run({
				program: 'return await tools.wait()',
				bindings: { tools: { wait } },
			})
			void run.then(() => {
				settled = true
			})

			await vi.advanceTimersByTimeAsync(2000)
			expect(wait).toHaveBeenCalled()
			expect(settled).toBe(false)

			release('ok')
			const result = await run
			expect(result.value).toBe('ok')
			expect(result.error).toBeUndefined()
		} finally {
			vi.useRealTimers()
		}
	})

	it('keeps the timeout paused while multiple tool calls are pending', async () => {
		vi.useFakeTimers()
		try {
			const runtime = new InlineCodeRuntime({ timeoutMs: 500 })
			let releaseA!: (value: JsonValue) => void
			let releaseB!: (value: JsonValue) => void
			const a = vi.fn(
				() =>
					new Promise<JsonValue>((resolve) => {
						releaseA = resolve
					})
			)
			const b = vi.fn(
				() =>
					new Promise<JsonValue>((resolve) => {
						releaseB = resolve
					})
			)
			const run = runtime.run({
				program: 'return await Promise.all([tools.a(), tools.b()])',
				bindings: { tools: { a, b } },
			})

			await vi.advanceTimersByTimeAsync(0)
			releaseA('a')
			await vi.advanceTimersByTimeAsync(2000)
			releaseB('b')
			const result = await run

			expect(result.value).toEqual(['a', 'b'])
			expect(result.error).toBeUndefined()
		} finally {
			vi.useRealTimers()
		}
	})

	it('times out a program that never settles', async () => {
		vi.useFakeTimers()
		try {
			const runtime = new InlineCodeRuntime()
			const run = runtime.run({
				program: 'await new Promise(() => {})\nreturn 1',
				bindings: emptyBindings(),
				timeoutMs: 100,
			})

			await vi.advanceTimersByTimeAsync(100)
			const result = await run

			expect(result.error).toMatchObject({ kind: 'timeout' })
		} finally {
			vi.useRealTimers()
		}
	})

	it('rejects oversized programs before execution', async () => {
		const runtime = new InlineCodeRuntime()
		const echo = vi.fn(async () => 'ok')
		const result = await runtime.run({
			program: 'x'.repeat(PROGRAM_BYTES_LIMIT + 1),
			bindings: { tools: { echo } },
		})

		expect(result.error).toMatchObject({ kind: 'exception' })
		expect(echo).not.toHaveBeenCalled()
	})

	it('keeps concurrent runs independent', async () => {
		const runtime = new InlineCodeRuntime()
		const [first, second] = await Promise.all([
			runtime.run({ program: 'return 1', bindings: emptyBindings() }),
			runtime.run({ program: 'return 2', bindings: emptyBindings() }),
		])

		expect(first.value).toBe(1)
		expect(second.value).toBe(2)
	})

	it('refuses new runs after dispose', async () => {
		const runtime = new InlineCodeRuntime()
		await runtime.dispose()
		const result = await runtime.run({ program: 'return 1', bindings: emptyBindings() })

		expect(result.error).toMatchObject({ kind: 'sandbox-unavailable' })
	})

	it('cancels active runs on dispose', async () => {
		const runtime = new InlineCodeRuntime()
		let release!: (value: JsonValue) => void
		const wait = vi.fn(
			() =>
				new Promise<JsonValue>((resolve) => {
					release = resolve
				})
		)
		const run = runtime.run({
			program: 'return await tools.wait()',
			bindings: { tools: { wait } },
		})
		await vi.waitFor(() => expect(wait).toHaveBeenCalled())
		await runtime.dispose()
		const result = await run

		expect(result.error).toMatchObject({ kind: 'abort', message: 'Code runtime disposed' })
		release('late')
	})
})
