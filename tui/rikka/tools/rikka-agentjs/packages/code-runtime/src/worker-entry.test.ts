import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

type ScopeListener = (event: { data: unknown }) => void

const LIMITS = { maxToolCalls: 10, maxOutputBytes: 1024, maxValueBytes: 1024 }

const BLOCKED_GLOBALS = [
	'fetch',
	'WebSocket',
	'XMLHttpRequest',
	'importScripts',
	'Worker',
	'SharedWorker',
	'postMessage',
	'close',
]

const originals = new Map<string, PropertyDescriptor | undefined>()
const sent: unknown[] = []
let listeners = new Set<ScopeListener>()

function emit(data: unknown): void {
	for (const listener of listeners) listener({ data })
}

function findSent(type: string): Record<string, unknown> | undefined {
	return (sent as Record<string, unknown>[]).find((message) => message.type === type)
}

beforeEach(async () => {
	vi.resetModules()
	sent.length = 0
	listeners = new Set()
	for (const name of BLOCKED_GLOBALS) {
		originals.set(name, Object.getOwnPropertyDescriptor(globalThis, name))
	}
	vi.stubGlobal('postMessage', (message: unknown) => {
		sent.push(message)
	})
	vi.stubGlobal('addEventListener', (type: string, listener: ScopeListener) => {
		if (type === 'message') listeners.add(listener)
	})
	await import('./worker-entry')
})

afterEach(() => {
	vi.unstubAllGlobals()
	for (const [name, descriptor] of originals) {
		if (descriptor) Object.defineProperty(globalThis, name, descriptor)
		else Reflect.deleteProperty(globalThis as object, name)
	}
	originals.clear()
})

describe('worker-entry', () => {
	it('runs a program and bridges tool calls back to the host', async () => {
		emit({
			type: 'run',
			code: "console.log('start', 1)\nreturn await tools.echo({ text: 'hi' })",
			bindings: ['tools.echo'],
			limits: LIMITS,
		})

		await vi.waitFor(() => expect(findSent('tool')).toBeDefined())
		expect(findSent('log')).toEqual({ type: 'log', text: 'start 1' })
		expect(findSent('tool')).toMatchObject({
			type: 'tool',
			name: 'tools.echo',
			args: { text: 'hi' },
		})

		const tool = findSent('tool')!
		emit({ type: 'tool-result', id: tool.id, value: { echoed: 'hi' } })

		await vi.waitFor(() => expect(findSent('done')).toBeDefined())
		expect(findSent('done')).toEqual({ type: 'done', value: { echoed: 'hi' } })
	})

	it('turns host tool errors into ToolCallError inside the program', async () => {
		emit({
			type: 'run',
			code: `try {
	await tools.fail()
} catch (error) {
	inspect(error instanceof ToolCallError, error.toolName, error.message)
}
return 'recovered'`,
			bindings: ['tools.fail'],
			limits: LIMITS,
		})

		await vi.waitFor(() => expect(findSent('tool')).toBeDefined())
		const tool = findSent('tool')!
		emit({ type: 'tool-error', id: tool.id, message: 'nope' })

		await vi.waitFor(() => expect(findSent('done')).toBeDefined())
		expect(findSent('log')).toEqual({ type: 'log', text: 'true tools.fail nope' })
		expect(findSent('done')).toEqual({ type: 'done', value: 'recovered' })
	})

	it('exposes args to the program', async () => {
		emit({
			type: 'run',
			code: 'return args.value',
			bindings: [],
			limits: LIMITS,
			args: { value: 7 },
		})

		await vi.waitFor(() => expect(findSent('done')).toBeDefined())
		expect(findSent('done')).toEqual({ type: 'done', value: 7 })
	})

	it('rejects non-JSON run args', () => {
		emit({
			type: 'run',
			code: 'return 1',
			bindings: [],
			limits: LIMITS,
			args: { bad: () => 1 },
		})

		expect(findSent('error')).toEqual({
			type: 'error',
			kind: 'protocol',
			message: 'Invalid host message',
		})
	})

	it('rejects invalid host messages', () => {
		emit({ type: 'unknown' })

		expect(findSent('error')).toEqual({
			type: 'error',
			kind: 'protocol',
			message: 'Invalid host message',
		})
	})

	it('rejects a second run message', () => {
		emit({ type: 'run', code: 'return 1', bindings: [], limits: LIMITS })
		emit({ type: 'run', code: 'return 2', bindings: [], limits: LIMITS })

		expect(findSent('error')).toEqual({
			type: 'error',
			kind: 'protocol',
			message: 'Duplicate run message',
		})
	})

	it('blocks network and nested worker globals', () => {
		for (const name of BLOCKED_GLOBALS) {
			expect((globalThis as Record<string, unknown>)[name]).toBeUndefined()
		}
	})
})
