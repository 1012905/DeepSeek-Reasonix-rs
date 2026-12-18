/**
 * Worker 运行时：每次运行新建 Worker，host 侧维护超时、中止、工具 RPC 与限额
 */
import { parseWorkerToHostMessage } from './protocol'
import type { HostToWorkerMessage, WorkerRunLimits, WorkerToHostMessage } from './protocol'
import {
	Countdown,
	OutputCollector,
	PROGRAM_BYTES_LIMIT,
	byteLength,
	errorMessage,
	failure,
	flattenBindings,
	resolveLimits,
	resolveTimeout,
	validateArgs,
	validateProgram,
} from './sandbox'
import type {
	CodeBindingFunction,
	CodeRunFailure,
	CodeRunLimits,
	CodeRunRequest,
	CodeRunResult,
	CodeRuntime,
	CodeRuntimeConstraints,
	JsonValue,
} from './types'

export interface WorkerCodeRuntimeOptions {
	workerFactory?: () => Worker
	timeoutMs?: number
	limits?: CodeRunLimits
}

type ToolRequest = Extract<WorkerToHostMessage, { type: 'tool' }>

export function createWorkerCodeRuntime(options: WorkerCodeRuntimeOptions = {}): CodeRuntime {
	return new WorkerCodeRuntime(options)
}

class WorkerCodeRuntime implements CodeRuntime {
	readonly language = 'javascript' as const
	readonly isolation = 'worker' as const
	readonly retainsState = false
	readonly constraints: CodeRuntimeConstraints

	private readonly options: WorkerCodeRuntimeOptions
	private readonly active = new Set<WorkerRun>()
	private disposed = false

	constructor(options: WorkerCodeRuntimeOptions) {
		this.options = options
		this.constraints = {
			timeoutMs: resolveTimeout(options.timeoutMs),
			limits: resolveLimits(options.limits),
			maxProgramBytes: PROGRAM_BYTES_LIMIT,
		}
	}

	run(request: CodeRunRequest): Promise<CodeRunResult> {
		if (this.disposed)
			return Promise.resolve(failure('sandbox-unavailable', 'Code runtime disposed'))
		const programFailure = validateProgram(request.program)
		if (programFailure) return Promise.resolve(programFailure)
		const argsFailure = validateArgs(request.args)
		if (argsFailure) return Promise.resolve(argsFailure)

		let bindings: Record<string, CodeBindingFunction>
		try {
			bindings = flattenBindings(request.bindings)
		} catch (error) {
			return Promise.resolve(
				failure('sandbox-unavailable', `Cannot create tool bindings: ${errorMessage(error)}`)
			)
		}

		const run = new WorkerRun({
			program: request.program,
			bindings,
			limits: resolveLimits(this.options.limits, request.limits),
			timeoutMs: resolveTimeout(this.options.timeoutMs, request.timeoutMs),
			signal: request.signal,
			workerFactory: this.options.workerFactory ?? defaultWorkerFactory,
			args: request.args,
			callOutput: request.callOutput === true,
		})
		this.active.add(run)
		void run.promise.then(() => this.active.delete(run))
		run.start()
		return run.promise
	}

	async dispose(): Promise<void> {
		this.disposed = true
		for (const run of this.active) run.cancel()
		this.active.clear()
	}
}

interface WorkerRunOptions {
	program: string
	bindings: Record<string, CodeBindingFunction>
	limits: WorkerRunLimits
	timeoutMs: number
	signal: AbortSignal | undefined
	workerFactory: () => Worker
	args: JsonValue | undefined
	callOutput: boolean
}

class WorkerRun {
	readonly promise: Promise<CodeRunResult>

	private readonly settle: (result: CodeRunResult) => void
	private readonly options: WorkerRunOptions
	private readonly collector: OutputCollector
	private worker: Worker | null = null
	private clock: Countdown | null = null
	private settled = false
	private inFlightTools = 0
	private toolCalls = 0

	constructor(options: WorkerRunOptions) {
		this.options = options
		this.collector = new OutputCollector(options.limits.maxOutputBytes)
		let settle!: (result: CodeRunResult) => void
		this.promise = new Promise<CodeRunResult>((resolve) => {
			settle = resolve
		})
		this.settle = settle
	}

	start(): void {
		const signal = this.options.signal
		if (signal?.aborted) {
			this.finish({ kind: 'abort', message: 'Aborted' })
			return
		}
		signal?.addEventListener('abort', this.onAbort, { once: true })

		let worker: Worker
		try {
			worker = this.options.workerFactory()
		} catch (error) {
			this.finish({
				kind: 'sandbox-unavailable',
				message: `Cannot create worker: ${errorMessage(error)}`,
			})
			return
		}
		this.worker = worker
		worker.addEventListener('message', this.onMessage)
		worker.addEventListener('error', this.onError)

		this.clock = new Countdown(this.options.timeoutMs, () => {
			this.finish({
				kind: 'timeout',
				message: `Execution timed out after ${this.options.timeoutMs} ms`,
			})
		})
		this.clock.start()

		this.post({
			type: 'run',
			code: this.options.program,
			bindings: Object.keys(this.options.bindings),
			limits: this.options.limits,
			...(this.options.args === undefined ? {} : { args: this.options.args }),
		})
	}

	cancel(): void {
		this.finish({ kind: 'abort', message: 'Code runtime disposed' })
	}

	private readonly onAbort = (): void => {
		this.finish({ kind: 'abort', message: 'Aborted' })
	}

	private readonly onMessage = (event: MessageEvent): void => {
		if (this.settled) return
		const message = parseWorkerToHostMessage(event.data)
		if (!message) {
			this.finish({ kind: 'protocol', message: 'Invalid worker message' })
			return
		}
		switch (message.type) {
			case 'log':
				this.collector.append(message.text)
				if (this.collector.truncated) {
					this.finish({
						kind: 'output-limit',
						message: `Output exceeded ${this.options.limits.maxOutputBytes} bytes`,
					})
				}
				break
			case 'tool':
				this.handleTool(message)
				break
			case 'done':
				if (message.value !== undefined) {
					const bytes = byteLength(JSON.stringify(message.value))
					if (bytes > this.options.limits.maxValueBytes) {
						this.finish({
							kind: 'output-limit',
							message: `Return value exceeded ${this.options.limits.maxValueBytes} bytes`,
						})
						return
					}
				}
				this.finish(undefined, message.value)
				break
			case 'error':
				this.finish({ kind: message.kind, message: message.message })
				break
		}
	}

	private readonly onError = (event: Event): void => {
		const detail = (event as { message?: unknown }).message
		const message =
			typeof detail === 'string' && detail !== '' ? detail : 'Worker exited unexpectedly'
		this.finish({ kind: 'worker-exit', message })
	}

	private handleTool(request: ToolRequest): void {
		this.toolCalls += 1
		if (this.toolCalls > this.options.limits.maxToolCalls) {
			this.finish({
				kind: 'tool-limit',
				message: `Tool call limit of ${this.options.limits.maxToolCalls} exceeded`,
			})
			return
		}

		this.inFlightTools += 1
		if (this.inFlightTools === 1) this.clock?.pause()

		const execute = this.options.bindings[request.name]
		if (!execute) {
			this.post({
				type: 'tool-error',
				id: request.id,
				message: `Unknown tool "${request.name}"`,
			})
			this.releaseTool()
			return
		}
		void this.invokeTool(request, execute)
	}

	private async invokeTool(request: ToolRequest, execute: CodeBindingFunction): Promise<void> {
		try {
			let value: JsonValue
			try {
				value = await execute(request.args)
			} catch (error) {
				if (this.settled) return
				if (this.options.signal?.aborted) {
					this.finish({ kind: 'abort', message: 'Aborted' })
					return
				}
				this.post({ type: 'tool-error', id: request.id, message: errorMessage(error) })
				return
			}
			if (this.settled) return
			if (this.options.signal?.aborted) {
				this.finish({ kind: 'abort', message: 'Aborted' })
				return
			}
			const normalized = normalizeToolValue(value, this.options.limits.maxValueBytes)
			if (!normalized.ok) {
				if (normalized.kind === 'output-limit') {
					this.post({
						type: 'tool-error',
						id: request.id,
						message: `Tool "${request.name}" result ${normalized.message}`,
					})
					return
				}
				this.finish({
					kind: 'invalid-output',
					message: `Tool "${request.name}" returned a non-JSON value: ${normalized.message}`,
				})
				return
			}
			if (this.options.callOutput) {
				this.collector.append(`${request.name}: ok`)
				if (this.collector.truncated) {
					this.finish({
						kind: 'output-limit',
						message: `Output exceeded ${this.options.limits.maxOutputBytes} bytes`,
					})
					return
				}
			}
			this.post({ type: 'tool-result', id: request.id, value: normalized.value })
		} finally {
			this.releaseTool()
		}
	}

	private releaseTool(): void {
		this.inFlightTools -= 1
		if (this.inFlightTools === 0 && !this.settled) this.clock?.resume()
	}

	private post(message: HostToWorkerMessage): void {
		if (this.settled || !this.worker) return
		try {
			this.worker.postMessage(message)
		} catch (error) {
			this.finish({
				kind: 'worker-exit',
				message: `Cannot send message to worker: ${errorMessage(error)}`,
			})
		}
	}

	private finish(error?: CodeRunFailure, value?: JsonValue): void {
		if (this.settled) return
		this.settled = true
		this.clock?.stop()
		this.options.signal?.removeEventListener('abort', this.onAbort)

		const worker = this.worker
		if (worker) {
			worker.removeEventListener('message', this.onMessage)
			worker.removeEventListener('error', this.onError)
			worker.terminate()
		}

		const truncated = this.collector.truncated || error?.kind === 'output-limit'
		this.settle({
			...(value === undefined ? {} : { value }),
			output: this.collector.output,
			...(truncated ? { outputTruncated: true } : {}),
			...(error ? { error } : {}),
		})
	}
}

type NormalizedToolValue =
	| { ok: true; value: JsonValue }
	| { ok: false; kind: 'invalid-output' | 'output-limit'; message: string }

function normalizeToolValue(value: unknown, maxBytes: number): NormalizedToolValue {
	let serialized: string | undefined
	try {
		serialized = JSON.stringify(value)
	} catch (error) {
		return { ok: false, kind: 'invalid-output', message: errorMessage(error) }
	}
	if (serialized === undefined) {
		return { ok: false, kind: 'invalid-output', message: 'value is not JSON-serializable' }
	}
	const bytes = byteLength(serialized)
	if (bytes > maxBytes) {
		return {
			ok: false,
			kind: 'output-limit',
			message: `is ${bytes} bytes; the limit is ${maxBytes} bytes`,
		}
	}
	return { ok: true, value: JSON.parse(serialized) as JsonValue }
}

function defaultWorkerFactory(): Worker {
	const entry = './worker-entry.js'
	return new Worker(new URL(entry, import.meta.url), { type: 'module' })
}
