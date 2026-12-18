import { describe, expect, it, vi } from 'vitest'

import type { WorkerRunLimits } from './protocol'
import {
	MAX_TIMEOUT_MS,
	MAX_TOOL_CALLS,
	OutputCollector,
	PROGRAM_BYTES_LIMIT,
	checkProgramSyntax,
	flattenBindings,
	resolveLimits,
	resolveTimeout,
	runSandbox,
	validateProgram,
} from './sandbox'
import type { CodeBindingFunction, JsonValue } from './types'

const LIMITS: WorkerRunLimits = {
	maxToolCalls: 200,
	maxOutputBytes: 64 * 1024,
	maxValueBytes: 256 * 1024,
}

function emptyBindings(): Record<string, CodeBindingFunction> {
	return Object.create(null) as Record<string, CodeBindingFunction>
}

async function run(
	program: string,
	bindings: Record<string, CodeBindingFunction> = emptyBindings(),
	overrides: Partial<WorkerRunLimits> = {},
	args?: JsonValue
) {
	const limits = { ...LIMITS, ...overrides }
	const collector = new OutputCollector(limits.maxOutputBytes)
	return runSandbox({
		program,
		bindings,
		limits,
		collector,
		...(args === undefined ? {} : { args }),
	})
}

describe('sandbox', () => {
	it('supports top-level await and serializes the return value', async () => {
		const result = await run('const value = await Promise.resolve(21)\nreturn value * 2')

		expect(result).toEqual({ value: 42, output: [] })
	})

	it('passes args to the program when provided', async () => {
		const result = await run(
			'return { value: args.value, nested: args.nested }',
			emptyBindings(),
			{},
			{ value: 7, nested: [1, 2] }
		)

		expect(result.value).toEqual({ value: 7, nested: [1, 2] })
		expect(result.error).toBeUndefined()
	})

	it('does not inject args when omitted', async () => {
		const result = await run('let args = 1\nreturn args')

		expect(result.value).toBe(1)
		expect(result.error).toBeUndefined()
	})

	it('rejects a binding namespace args when args are provided', async () => {
		const result = await run('return 1', { 'args.echo': async () => 1 }, {}, { value: 1 })

		expect(result.error).toMatchObject({ kind: 'sandbox-unavailable' })
		expect(result.error?.message).toContain('args')
	})

	it('captures inspect and console output in order', async () => {
		const result = await run(
			"console.log('start', { step: 1 })\ninspect('done')\nconsole.error('oops')"
		)

		expect(result.output).toEqual([
			{ type: 'text', text: 'start {"step":1}' },
			{ type: 'text', text: 'done' },
			{ type: 'text', text: 'oops' },
		])
		expect(result.error).toBeUndefined()
	})

	it('appends a success line for every call when callOutput is on', async () => {
		const collector = new OutputCollector(LIMITS.maxOutputBytes)
		const result = await runSandbox({
			program: `await tools.echo({ text: 'hi' })
try {
	await tools.bad({})
} catch (error) {
	inspect(error.toolName)
}`,
			bindings: {
				'tools.echo': async () => ({ echoed: 'hi' }),
				'tools.bad': async () => {
					throw new Error('nope')
				},
			},
			limits: LIMITS,
			collector,
			callOutput: true,
		})

		expect(result.output).toEqual([
			{ type: 'text', text: 'tools.echo: ok' },
			{ type: 'text', text: 'tools.bad' },
		])
		expect(result.error).toBeUndefined()
	})

	it('exposes tool failures as ToolCallError with toolName', async () => {
		const fail = vi.fn(async () => {
			throw new Error('nope')
		})
		const result = await run(
			`try {
				await tools.fail({})
			} catch (error) {
				return {
					isToolCallError: error instanceof ToolCallError,
					toolName: error.toolName,
					message: error.message,
				}
			}`,
			{ 'tools.fail': fail }
		)

		expect(result.value).toEqual({
			isToolCallError: true,
			toolName: 'tools.fail',
			message: 'nope',
		})
	})

	it('reports syntax errors as exceptions', async () => {
		const result = await run('return (')

		expect(result.error).toMatchObject({ kind: 'exception' })
		expect(result.output).toEqual([])
	})

	it('truncates output at the byte limit and reports output-limit', async () => {
		const output = await run("console.log('a'.repeat(20))", emptyBindings(), {
			maxOutputBytes: 16,
		})

		expect(output.output).toEqual([{ type: 'text', text: 'a'.repeat(16) }])
		expect(output.outputTruncated).toBe(true)
		expect(output.error).toMatchObject({ kind: 'output-limit' })
	})

	it('truncates multibyte output without splitting characters', () => {
		const collector = new OutputCollector(4)
		collector.append('你好')

		expect(collector.output).toEqual([{ type: 'text', text: '你' }])
		expect(collector.truncated).toBe(true)
	})

	it('rejects programs larger than the byte limit', async () => {
		const program = `return '${'x'.repeat(PROGRAM_BYTES_LIMIT)}'`
		const result = validateProgram(program)

		expect(result?.error).toMatchObject({ kind: 'exception' })
		expect(result?.error?.message).toContain(String(PROGRAM_BYTES_LIMIT))
	})

	it('enforces the tool call limit even when the program catches the error', async () => {
		const ping = vi.fn(async () => 'ok')
		const result = await run(
			`try {
				await tools.ping()
				await tools.ping()
			} catch (error) {
				console.log('caught')
			}
			return 'done'`,
			{ 'tools.ping': ping },
			{ maxToolCalls: 1 }
		)

		expect(ping).toHaveBeenCalledTimes(1)
		expect(result.error).toMatchObject({ kind: 'tool-limit' })
		expect(result.value).toBeUndefined()
	})

	it('rejects non JSON return values', async () => {
		const result = await run('return () => 1')

		expect(result.error).toMatchObject({ kind: 'invalid-output' })
	})

	it('rejects circular return values', async () => {
		const result = await run('const value = {}\nvalue.self = value\nreturn value')

		expect(result.error).toMatchObject({ kind: 'invalid-output' })
	})

	it('enforces the return value byte limit', async () => {
		const result = await run("return '0123456789'", emptyBindings(), { maxValueBytes: 8 })

		expect(result.error).toMatchObject({ kind: 'output-limit' })
	})

	it('keeps circular structures inspectable', async () => {
		const result = await run('const value = {}\nvalue.self = value\ninspect(value)')

		expect(result.output).toEqual([{ type: 'text', text: '{"self":"[Circular]"}' }])
		expect(result.error).toBeUndefined()
	})

	it('rejects reserved binding namespaces', () => {
		expect(() => flattenBindings({ inspect: {} })).toThrow('reserved')
	})

	it('clamps host limits to the hard caps', () => {
		expect(resolveLimits(undefined, { maxToolCalls: MAX_TOOL_CALLS + 1 }).maxToolCalls).toBe(
			MAX_TOOL_CALLS
		)
		expect(resolveLimits(undefined, { maxToolCalls: 0 }).maxToolCalls).toBe(1)
		expect(resolveTimeout(MAX_TIMEOUT_MS + 1)).toBe(MAX_TIMEOUT_MS)
	})
})

describe('checkProgramSyntax', () => {
	it('accepts valid sandbox programs', () => {
		expect(
			checkProgramSyntax('const value = await Promise.resolve(1)\nreturn value', ['tools'])
		).toBeNull()
	})

	it('reports syntax errors and unsupported module syntax', () => {
		expect(checkProgramSyntax('return (')).not.toBeNull()
		expect(checkProgramSyntax("import value from 'value'")).not.toBeNull()
	})

	it('rejects declarations that collide with binding roots', () => {
		expect(checkProgramSyntax('let tools = 1\nreturn tools', ['tools'])).not.toBeNull()
	})

	it('only injects args when requested', () => {
		expect(checkProgramSyntax('let args = 1\nreturn args', ['tools'])).toBeNull()
		expect(
			checkProgramSyntax('let args = 1\nreturn args', ['tools'], { args: true })
		).not.toBeNull()
	})

	it('reports args binding conflicts', () => {
		expect(checkProgramSyntax('return 1', ['args'], { args: true })).toContain('conflicts')
	})
})
