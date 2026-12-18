import { describe, expect, it, vi } from 'vitest'

import type { HostToWorkerMessage } from './protocol'
import {
	DEFAULT_MAX_OUTPUT_BYTES,
	DEFAULT_MAX_TOOL_CALLS,
	DEFAULT_MAX_VALUE_BYTES,
	DEFAULT_TIMEOUT_MS,
	MAX_TOOL_CALLS,
	PROGRAM_BYTES_LIMIT,
} from './sandbox'
import type { CodeBindingFunction, JsonValue } from './types'
import { createWorkerCodeRuntime } from './worker'
import type { WorkerCodeRuntimeOptions } from './worker'

class FakeWorker {
	readonly sent: HostToWorkerMessage[] = []
	terminated = false

	private readonly listeners = new Map<string, Set<(event: any) => void>>()

	postMessage(message: unknown): void {
		this.sent.push(message as HostToWorkerMessage)
	}

	addEventListener(type: string, listener: (event: any) => void): void {
		let listeners = this.listeners.get(type)
		if (!listeners) {
			listeners = new Set()
			this.listeners.set(type, listeners)
		}
		listeners.add(listener)
	}

	removeEventListener(type: string, listener: (event: any) => void): void {
		this.listeners.get(type)?.delete(listener)
	}

	terminate(): void {
		this.terminated = true
	}

	emit(message: unknown): void {
		for (const listener of this.listeners.get('message') ?? []) {
			listener({ data: message })
		}
	}

	fail(message: string): void {
		for (const listener of this.listeners.get('error') ?? []) {
			listener({ message })
		}
	}
}

function emptyBindings(): Record<string, CodeBindingFunction> {
	return Object.create(null) as Record<string, CodeBindingFunction>
}

function setup(options: Partial<WorkerCodeRuntimeOptions> = {}) {
	const worker = new FakeWorker()
	const runtime = createWorkerCodeRuntime({
		workerFactory: () => worker as unknown as Worker,
		...options,
	})
	return { worker, runtime }
}

function lastSent(worker: FakeWorker): HostToWorkerMessage {
	return worker.sent[worker.sent.length - 1]
}

describe('createWorkerCodeRuntime', () => {
	it('reports resolved default constraints', () => {
		const { runtime } = setup()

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
		const { runtime } = setup({
			timeoutMs: 5_000,
			limits: { maxOutputBytes: 1_024 },
		})

		expect(runtime.constraints).toEqual({
			timeoutMs: 5_000,
			maxProgramBytes: PROGRAM_BYTES_LIMIT,
			limits: {
				maxToolCalls: DEFAULT_MAX_TOOL_CALLS,
				maxOutputBytes: 1_024,
				maxValueBytes: DEFAULT_MAX_VALUE_BYTES,
			},
		})
	})

	it('bridges tool calls between the worker and host bindings', async () => {
		const { worker, runtime } = setup()
		const echo = vi.fn(async (args: unknown): Promise<JsonValue> => {
			const { text } = args as { text: string }
			return { echoed: text }
		})
		const run = runtime.run({
			program: 'return await tools.echo({ text: "hi" })',
			bindings: { tools: { echo } },
		})

		expect(worker.sent[0]).toMatchObject({
			type: 'run',
			code: 'return await tools.echo({ text: "hi" })',
			bindings: ['tools.echo'],
			limits: {
				maxToolCalls: 200,
				maxOutputBytes: 64 * 1024,
				maxValueBytes: 256 * 1024,
			},
		})

		worker.emit({ type: 'tool', id: 3, name: 'tools.echo', args: { text: 'hi' } })
		await vi.waitFor(() => expect(worker.sent).toHaveLength(2))
		expect(worker.sent[1]).toEqual({ type: 'tool-result', id: 3, value: { echoed: 'hi' } })

		worker.emit({ type: 'log', text: 'logged' })
		worker.emit({ type: 'done', value: 42 })
		const result = await run

		expect(result).toEqual({ value: 42, output: [{ type: 'text', text: 'logged' }] })
		expect(worker.terminated).toBe(true)
	})

	it('appends a success line for a finished call when callOutput is on', async () => {
		const { worker, runtime } = setup()
		const run = runtime.run({
			program: 'await tools.echo({ text: "hi" })',
			bindings: { tools: { echo: async () => ({ echoed: 'hi' }) } },
			callOutput: true,
		})

		worker.emit({ type: 'tool', id: 5, name: 'tools.echo', args: { text: 'hi' } })
		await vi.waitFor(() => expect(worker.sent).toHaveLength(2))
		worker.emit({ type: 'done' })
		const result = await run

		expect(result.output).toEqual([{ type: 'text', text: 'tools.echo: ok' }])
	})

	it('sends args to the worker run message', async () => {
		const { worker, runtime } = setup()
		const run = runtime.run({
			program: 'return args.value',
			bindings: { tools: emptyBindings() },
			args: { value: 3 },
		})

		expect(worker.sent[0]).toMatchObject({ type: 'run', args: { value: 3 } })

		worker.emit({ type: 'done', value: 3 })
		const result = await run
		expect(result.value).toBe(3)
		expect(result.error).toBeUndefined()
	})

	it('omits args when not provided', async () => {
		const { worker, runtime } = setup()
		const run = runtime.run({ program: 'return 1', bindings: { tools: emptyBindings() } })

		expect(worker.sent[0]).not.toHaveProperty('args')

		worker.emit({ type: 'done', value: 1 })
		await run
	})

	it('returns tool failures as tool-error messages', async () => {
		const { worker, runtime } = setup()
		const fail = vi.fn(async () => {
			throw new Error('nope')
		})
		const run = runtime.run({
			program: 'await tools.fail()',
			bindings: { tools: { fail } },
		})

		worker.emit({ type: 'tool', id: 1, name: 'tools.fail' })
		await vi.waitFor(() => expect(worker.sent).toHaveLength(2))
		expect(worker.sent[1]).toEqual({ type: 'tool-error', id: 1, message: 'nope' })

		worker.emit({ type: 'done', value: 'recovered' })
		const result = await run

		expect(result.value).toBe('recovered')
		expect(result.error).toBeUndefined()
	})

	it('reports invalid worker messages as protocol errors', async () => {
		const { worker, runtime } = setup()
		const run = runtime.run({ program: 'return 1', bindings: { tools: emptyBindings() } })

		worker.emit({ type: 'unknown' })
		const result = await run

		expect(result.error).toMatchObject({ kind: 'protocol' })
		expect(worker.terminated).toBe(true)
	})

	it('reports worker crashes as worker-exit', async () => {
		const { worker, runtime } = setup()
		const run = runtime.run({ program: 'return 1', bindings: { tools: emptyBindings() } })

		worker.fail('worker crashed')
		const result = await run

		expect(result.error).toEqual({ kind: 'worker-exit', message: 'worker crashed' })
		expect(worker.terminated).toBe(true)
	})

	it('preserves worker error kinds', async () => {
		const { worker, runtime } = setup()
		const run = runtime.run({
			program: 'throw new Error("boom")',
			bindings: { tools: emptyBindings() },
		})

		worker.emit({ type: 'error', kind: 'exception', message: 'boom' })
		const result = await run

		expect(result.error).toEqual({ kind: 'exception', message: 'boom' })
	})

	it('times out when the worker does not respond', async () => {
		vi.useFakeTimers()
		try {
			const { worker, runtime } = setup()
			const run = runtime.run({
				program: 'return 1',
				bindings: { tools: emptyBindings() },
				timeoutMs: 1000,
			})

			await vi.advanceTimersByTimeAsync(1000)
			const result = await run

			expect(result.error).toMatchObject({ kind: 'timeout' })
			expect(worker.terminated).toBe(true)
		} finally {
			vi.useRealTimers()
		}
	})

	it('pauses the timeout while a tool RPC is pending', async () => {
		vi.useFakeTimers()
		try {
			const { worker, runtime } = setup()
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
				timeoutMs: 500,
			})

			worker.emit({ type: 'tool', id: 1, name: 'tools.wait' })
			await vi.advanceTimersByTimeAsync(2000)
			expect(worker.terminated).toBe(false)

			release('ok')
			await vi.advanceTimersByTimeAsync(0)
			expect(lastSent(worker)).toEqual({ type: 'tool-result', id: 1, value: 'ok' })

			worker.emit({ type: 'done', value: 'ok' })
			const result = await run
			expect(result.value).toBe('ok')
			expect(result.error).toBeUndefined()
		} finally {
			vi.useRealTimers()
		}
	})

	it('aborts while a tool RPC is pending', async () => {
		const { worker, runtime } = setup()
		const controller = new AbortController()
		const wait = vi.fn(() => new Promise<JsonValue>(() => {}))
		const run = runtime.run({
			program: 'return await tools.wait()',
			bindings: { tools: { wait } },
			signal: controller.signal,
		})

		worker.emit({ type: 'tool', id: 1, name: 'tools.wait' })
		await vi.waitFor(() => expect(wait).toHaveBeenCalled())
		controller.abort()
		const result = await run

		expect(result.error).toMatchObject({ kind: 'abort' })
		expect(worker.terminated).toBe(true)
	})

	it('stops at the output byte limit', async () => {
		const { worker, runtime } = setup()
		const run = runtime.run({ program: 'return 1', bindings: { tools: emptyBindings() } })

		worker.emit({ type: 'log', text: 'x'.repeat(64 * 1024 + 1) })
		const result = await run

		expect(result.error).toMatchObject({ kind: 'output-limit' })
		expect(result.outputTruncated).toBe(true)
		expect(result.output).toEqual([{ type: 'text', text: 'x'.repeat(64 * 1024) }])
		expect(worker.terminated).toBe(true)
	})

	it('stops repeated tool requests at the limit', async () => {
		const { worker, runtime } = setup()
		const ping = vi.fn(async () => 'ok')
		const run = runtime.run({
			program: 'await tools.ping()\nawait tools.ping()',
			bindings: { tools: { ping } },
			limits: { maxToolCalls: 1 },
		})

		worker.emit({ type: 'tool', id: 1, name: 'tools.ping' })
		await vi.waitFor(() => expect(worker.sent).toHaveLength(2))
		worker.emit({ type: 'tool', id: 2, name: 'tools.ping' })
		const result = await run

		expect(ping).toHaveBeenCalledTimes(1)
		expect(result.error).toMatchObject({ kind: 'tool-limit' })
		expect(worker.terminated).toBe(true)
	})

	it('reports worker factory failures as sandbox-unavailable', async () => {
		const runtime = createWorkerCodeRuntime({
			workerFactory: () => {
				throw new Error('no worker')
			},
		})
		const result = await runtime.run({ program: 'return 1', bindings: { tools: emptyBindings() } })

		expect(result.error).toMatchObject({ kind: 'sandbox-unavailable' })
		expect(result.error?.message).toContain('no worker')
	})

	it('cancels active runs on dispose', async () => {
		const { worker, runtime } = setup()
		const run = runtime.run({ program: 'return 1', bindings: { tools: emptyBindings() } })

		await runtime.dispose()
		const result = await run

		expect(result.error).toMatchObject({ kind: 'abort' })
		expect(worker.terminated).toBe(true)
	})

	it('reports oversized tool results as tool errors and keeps the run alive', async () => {
		const { worker, runtime } = setup()
		const big = vi.fn(async () => '0123456789')
		const run = runtime.run({
			program: 'return await tools.big()',
			bindings: { tools: { big } },
			limits: { maxValueBytes: 8 },
		})

		worker.emit({ type: 'tool', id: 1, name: 'tools.big' })
		await vi.waitFor(() => expect(worker.sent).toHaveLength(2))
		expect(worker.sent[1]).toMatchObject({ type: 'tool-error', id: 1 })
		expect((worker.sent[1] as { message: string }).message).toContain('the limit is 8 bytes')
		expect(worker.terminated).toBe(false)

		worker.emit({ type: 'done', value: 'ok' })
		const result = await run

		expect(result.value).toBe('ok')
		expect(result.error).toBeUndefined()
	})

	it('clamps request limits to the hard caps', async () => {
		const { worker, runtime } = setup()
		const run = runtime.run({
			program: 'return 1',
			bindings: { tools: emptyBindings() },
			limits: { maxToolCalls: MAX_TOOL_CALLS + 100 },
		})

		expect(worker.sent[0]).toMatchObject({
			type: 'run',
			limits: { maxToolCalls: MAX_TOOL_CALLS },
		})
		worker.emit({ type: 'done' })
		await run
	})
})
