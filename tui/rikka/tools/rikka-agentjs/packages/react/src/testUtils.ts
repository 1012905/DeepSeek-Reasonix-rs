/**
 * 测试专用：假 Agent、快照与挂载工具
 */
import type { Agent, AgentSnapshot, TurnResult } from '@rikka-agentjs/agent'
import { type ReactElement, act } from 'react'
import { createRoot } from 'react-dom/client'
import { vi } from 'vitest'

;(globalThis as any).IS_REACT_ACT_ENVIRONMENT = true

export const CAPABILITIES = {
	tools: true,
	streaming: false,
	reasoning: false,
	namedToolChoice: true,
	contextWindow: 8192,
	vision: false,
}

export function createSnapshot(): AgentSnapshot {
	return {
		status: 'idle',
		messages: [],
		streaming: null,
		activity: null,
		pendingApproval: null,
		usage: { promptTokens: 0, completionTokens: 0, totalTokens: 0 },
		context: {
			estimatedTokens: 0,
			contextWindow: CAPABILITIES.contextWindow,
			ratio: 0,
			threshold: 0.8,
			turns: 0,
			compressible: false,
			byRole: { system: 0, user: 0, assistant: 0, tool: 0 },
		},
		lastTurn: null,
		model: null,
		environment: {
			presentation: 'native',
			tools: [],
			code: null,
			plugins: [],
			contexts: [],
			visualContexts: [],
			runtime: {
				maxStepsPerTurn: 8,
				stream: false,
				compression: { threshold: 0.8, keepRecentTurns: 2 },
			},
			prompt: null,
		},
		error: null,
	}
}

export class FakeAgent {
	readonly listeners = new Set<(snapshot: AgentSnapshot) => void>()
	current: AgentSnapshot = createSnapshot()
	readonly send = vi.fn(async (_input: unknown): Promise<TurnResult> => ({
		stopReason: 'completed',
		message: 'ok',
	}))
	readonly stop = vi.fn()
	readonly setLLM = vi.fn()
	readonly updateLLM = vi.fn()
	readonly setGeneration = vi.fn()
	readonly setReasoning = vi.fn()
	readonly regenerate = vi.fn(async (): Promise<TurnResult> => ({
		stopReason: 'completed',
		message: 'regenerated',
	}))
	readonly rewind = vi.fn()
	readonly replaceMessages = vi.fn()
	readonly compress = vi.fn(async () => ({
		changed: false,
		beforeTokens: 0,
		afterTokens: 0,
		droppedMessages: 0,
		archived: [],
	}))
	readonly setCompression = vi.fn()
	readonly reset = vi.fn()

	get snapshot(): AgentSnapshot {
		return this.current
	}

	subscribe(listener: (snapshot: AgentSnapshot) => void): () => void {
		this.listeners.add(listener)
		return () => {
			this.listeners.delete(listener)
		}
	}

	update(patch: Partial<AgentSnapshot>): void {
		this.current = { ...this.current, ...patch }
		for (const listener of [...this.listeners]) listener(this.current)
	}
}

export function asAgent(fake: FakeAgent): Agent {
	return fake as unknown as Agent
}

export async function mount(node: ReactElement) {
	const container = document.createElement('div')
	const root = createRoot(container)
	await act(async () => {
		root.render(node)
	})
	return { container, root }
}
