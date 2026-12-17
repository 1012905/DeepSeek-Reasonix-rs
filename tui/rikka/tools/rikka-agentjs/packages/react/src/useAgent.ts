import type { Agent, AgentSnapshot, CompressResult, TurnResult } from '@rikka-agentjs/agent'
import { useCallback, useSyncExternalStore } from 'react'

export interface UseAgentResult {
	/** 最近一次提交的不可变快照 */
	snapshot: AgentSnapshot
	/** 发送一条用户消息并执行一轮 */
	send: (input: Parameters<Agent['send']>[0]) => Promise<TurnResult>
	/** 中止当前轮次，idle 时无副作用 */
	stop: () => void
	/** 在两轮之间切换模型 */
	setLLM: (input: Parameters<Agent['setLLM']>[0]) => void
	/** 在两轮之间原地更新模型配置（模型名、能力位、密钥等） */
	updateLLM: (patch: Parameters<Agent['updateLLM']>[0]) => void
	/** 在两轮之间更新生成参数 */
	setGeneration: (generation: Parameters<Agent['setGeneration']>[0]) => void
	/** 在两轮之间切换思考档位 */
	setReasoning: (reasoning: Parameters<Agent['setReasoning']>[0]) => void
	/** 丢弃最后一轮回复并用同一条用户消息重跑 */
	regenerate: () => Promise<TurnResult>
	/** 删除该消息及其之后的全部消息 */
	rewind: (messageId: string) => void
	/** 整体替换会话历史，用于多会话切换 */
	replaceMessages: (
		messages: Parameters<Agent['replaceMessages']>[0],
		options?: Parameters<Agent['replaceMessages']>[1]
	) => void
	/** 手动压缩历史 */
	compress: (options?: Parameters<Agent['compress']>[0]) => Promise<CompressResult>
	/** 在两轮之间更新压缩策略 */
	setCompression: (config: Parameters<Agent['setCompression']>[0]) => void
	/** 清空消息与用量 */
	reset: () => void
}

/** 订阅 Agent snapshot；动作函数在 `agent` 不变时保持引用稳定 */
export function useAgent(agent: Agent): UseAgentResult {
	const subscribe = useCallback((onChange: () => void) => agent.subscribe(onChange), [agent])
	const getSnapshot = useCallback(() => agent.snapshot, [agent])

	const send = useCallback((input: Parameters<Agent['send']>[0]) => agent.send(input), [agent])
	const stop = useCallback(() => agent.stop(), [agent])
	const setLLM = useCallback(
		(input: Parameters<Agent['setLLM']>[0]) => agent.setLLM(input),
		[agent]
	)
	const updateLLM = useCallback(
		(patch: Parameters<Agent['updateLLM']>[0]) => agent.updateLLM(patch),
		[agent]
	)
	const setGeneration = useCallback(
		(generation: Parameters<Agent['setGeneration']>[0]) => agent.setGeneration(generation),
		[agent]
	)
	const setReasoning = useCallback(
		(reasoning: Parameters<Agent['setReasoning']>[0]) => agent.setReasoning(reasoning),
		[agent]
	)
	const regenerate = useCallback(() => agent.regenerate(), [agent])
	const rewind = useCallback((messageId: string) => agent.rewind(messageId), [agent])
	const replaceMessages = useCallback(
		(
			messages: Parameters<Agent['replaceMessages']>[0],
			options?: Parameters<Agent['replaceMessages']>[1]
		) => agent.replaceMessages(messages, options),
		[agent]
	)
	const compress = useCallback(
		(options?: Parameters<Agent['compress']>[0]) => agent.compress(options),
		[agent]
	)
	const setCompression = useCallback(
		(config: Parameters<Agent['setCompression']>[0]) => agent.setCompression(config),
		[agent]
	)
	const reset = useCallback(() => agent.reset(), [agent])

	const snapshot = useSyncExternalStore(subscribe, getSnapshot, getSnapshot)

	return {
		snapshot,
		send,
		stop,
		setLLM,
		updateLLM,
		setGeneration,
		setReasoning,
		regenerate,
		rewind,
		replaceMessages,
		compress,
		setCompression,
		reset,
	}
}
