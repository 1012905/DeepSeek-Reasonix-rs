/**
 * Inline 运行时：同线程 AsyncFunction 执行，仅用于 Node 与测试
 */
import {
	Countdown,
	OutputCollector,
	PROGRAM_BYTES_LIMIT,
	errorMessage,
	failure,
	flattenBindings,
	resolveLimits,
	resolveTimeout,
	runSandbox,
	validateArgs,
	validateProgram,
} from './sandbox'
import type {
	CodeBindingFunction,
	CodeRunLimits,
	CodeRunRequest,
	CodeRunResult,
	CodeRuntime,
	CodeRuntimeConstraints,
} from './types'

export interface InlineCodeRuntimeOptions {
	timeoutMs?: number
	limits?: CodeRunLimits
}

const TIMEOUT = Symbol('timeout')
const ABORT = Symbol('abort')

interface AbortWait {
	promise: Promise<typeof ABORT>
	dispose: () => void
}

function waitForAbort(signal: AbortSignal | undefined): AbortWait {
	if (!signal) return { promise: new Promise(() => {}), dispose: () => {} }
	let listener: (() => void) | undefined
	const promise = new Promise<typeof ABORT>((resolve) => {
		if (signal.aborted) {
			resolve(ABORT)
			return
		}
		listener = () => resolve(ABORT)
		signal.addEventListener('abort', listener, { once: true })
	})
	return {
		promise,
		dispose: () => {
			if (listener) signal.removeEventListener('abort', listener)
		},
	}
}

function abortMessage(reason: unknown): string {
	return typeof reason === 'string' && reason !== '' ? reason : 'Aborted'
}

export class InlineCodeRuntime implements CodeRuntime {
	readonly language = 'javascript' as const
	readonly isolation = 'inline' as const
	readonly retainsState = false
	readonly constraints: CodeRuntimeConstraints

	private readonly timeoutMs: number | undefined
	private readonly limits: CodeRunLimits | undefined
	private readonly active = new Set<AbortController>()
	private disposed = false

	constructor(options: InlineCodeRuntimeOptions = {}) {
		this.timeoutMs = options.timeoutMs
		this.limits = options.limits
		this.constraints = {
			timeoutMs: resolveTimeout(options.timeoutMs),
			limits: resolveLimits(options.limits),
			maxProgramBytes: PROGRAM_BYTES_LIMIT,
		}
	}

	async run(request: CodeRunRequest): Promise<CodeRunResult> {
		if (this.disposed) return failure('sandbox-unavailable', 'Code runtime disposed')
		const programFailure = validateProgram(request.program)
		if (programFailure) return programFailure
		const argsFailure = validateArgs(request.args)
		if (argsFailure) return argsFailure
		let runArgs = request.args
		if (runArgs !== undefined) {
			try {
				runArgs = structuredClone(runArgs)
			} catch (error) {
				return failure('exception', `Cannot copy args: ${errorMessage(error)}`)
			}
		}

		let bindings: Record<string, CodeBindingFunction>
		try {
			bindings = flattenBindings(request.bindings)
		} catch (error) {
			return failure('sandbox-unavailable', `Cannot create tool bindings: ${errorMessage(error)}`)
		}

		const limits = resolveLimits(this.limits, request.limits)
		const timeoutMs = resolveTimeout(this.timeoutMs, request.timeoutMs)
		const collector = new OutputCollector(limits.maxOutputBytes)
		const signal = request.signal
		if (signal?.aborted) return failure('abort', abortMessage(signal.reason))

		const controller = new AbortController()
		const forwardAbort = () => controller.abort(signal?.reason)
		signal?.addEventListener('abort', forwardAbort, { once: true })
		this.active.add(controller)
		try {
			let stopped = false
			let pendingTools = 0
			let expire!: () => void
			const deadline = new Promise<void>((resolve) => {
				expire = () => resolve()
			})
			const clock = new Countdown(timeoutMs, expire)
			const aborted = waitForAbort(controller.signal)

			const pausedBindings = Object.create(null) as Record<string, CodeBindingFunction>
			for (const [name, execute] of Object.entries(bindings)) {
				pausedBindings[name] = async (args: unknown) => {
					if (stopped) throw new Error('Execution stopped')
					pendingTools += 1
					if (pendingTools === 1) clock.pause()
					try {
						return await execute(args)
					} finally {
						pendingTools -= 1
						if (pendingTools === 0 && !stopped) clock.resume()
					}
				}
			}

			clock.start()
			const execution = runSandbox({
				program: request.program,
				bindings: pausedBindings,
				limits,
				collector,
				...(request.args === undefined ? {} : { args: runArgs }),
				...(request.callOutput ? { callOutput: true } : {}),
			})
			const outcome = await Promise.race([execution, deadline.then(() => TIMEOUT), aborted.promise])

			if (typeof outcome === 'symbol') {
				stopped = true
				clock.stop()
				aborted.dispose()
				execution.catch(() => {})
				const kind = outcome === TIMEOUT ? 'timeout' : 'abort'
				const message =
					kind === 'timeout'
						? `Execution timed out after ${timeoutMs} ms`
						: abortMessage(controller.signal.reason)
				return failure(kind, message, collector.output, collector.truncated)
			}

			clock.stop()
			aborted.dispose()
			return outcome
		} finally {
			this.active.delete(controller)
			signal?.removeEventListener('abort', forwardAbort)
		}
	}

	async dispose(): Promise<void> {
		this.disposed = true
		for (const controller of this.active) controller.abort('Code runtime disposed')
		this.active.clear()
	}
}
