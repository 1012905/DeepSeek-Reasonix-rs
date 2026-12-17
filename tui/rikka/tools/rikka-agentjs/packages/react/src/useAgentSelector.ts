import type { Agent, AgentSnapshot } from '@rikka-agentjs/agent'
import { useCallback, useRef, useSyncExternalStore } from 'react'

/**
 * 只订阅 selector 选中的值，默认用 `Object.is` 比较
 *
 * selector 必须返回原始值或稳定引用；返回新对象时传入自定义比较，否则会触发重复渲染
 *
 * 替换 `agent` 时按实例重新选择，不复用旧 agent 的缓存值
 */
export function useAgentSelector<T>(
	agent: Agent,
	selector: (snapshot: AgentSnapshot) => T,
	isEqual: (previous: T, next: T) => boolean = Object.is
): T {
	const cache = useRef<{ agent: Agent; value: T } | null>(null)

	const subscribe = useCallback((onChange: () => void) => agent.subscribe(onChange), [agent])

	const getSelection = useCallback(() => {
		const next = selector(agent.snapshot)
		const previous = cache.current
		if (previous && previous.agent === agent && isEqual(previous.value, next)) {
			return previous.value
		}
		cache.current = { agent, value: next }
		return next
	}, [agent, selector, isEqual])

	return useSyncExternalStore(subscribe, getSelection, getSelection)
}
