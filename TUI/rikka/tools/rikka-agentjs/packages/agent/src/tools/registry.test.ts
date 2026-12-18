import * as z from 'zod/v4'
import { describe, expect, it } from 'vitest'

import { AgentError } from '../errors'
import type { Tool } from '../types'
import { ToolRegistry } from './registry'

const alpha = {
	description: 'Alpha tool',
	inputSchema: z.object({ value: z.string() }),
	execute: async () => ({ content: 'a' }),
} satisfies Tool<{ value: string }>

const beta = {
	description: 'Beta tool',
	inputSchema: z.object({ count: z.number().optional() }),
	execute: async () => ({ content: 'b' }),
} satisfies Tool<{ count?: number }>

describe('ToolRegistry', () => {
	it('rejects duplicate names', () => {
		const registry = new ToolRegistry()
		registry.register('alpha', alpha)
		expect(() => registry.register('alpha', beta)).toThrowError(AgentError)
	})

	it('lists tools in stable name order', () => {
		const registry = new ToolRegistry()
		registry.register('beta', beta)
		registry.register('alpha', alpha)
		expect(registry.names()).toEqual(['alpha', 'beta'])
		expect(registry.size).toBe(2)
		expect(registry.has('beta')).toBe(true)
		expect(registry.get('missing')).toBeUndefined()
	})

	it('projects zod schemas once and invalidates on register', () => {
		const registry = new ToolRegistry()
		registry.register('alpha', alpha)
		const first = registry.schemas()
		expect(first).toHaveLength(1)
		expect(first[0]).toMatchObject({ name: 'alpha', description: 'Alpha tool' })
		expect(first[0].parameters).not.toHaveProperty('$schema')
		expect(first[0].parameters).toMatchObject({ type: 'object' })
		expect(registry.schemas()).toBe(first)

		registry.register('beta', beta)
		expect(registry.schemas()).not.toBe(first)
		expect(registry.schemas().map((schema) => schema.name)).toEqual(['alpha', 'beta'])
	})
})
