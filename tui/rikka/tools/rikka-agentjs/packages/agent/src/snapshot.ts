/**
 * snapshot 构造：每次状态变更生成新的不可变对象
 */
import type { AgentSnapshot } from './types'

export interface SnapshotState {
	status: AgentSnapshot['status']
	messages: readonly AgentSnapshot['messages'][number][]
	streaming: AgentSnapshot['streaming']
	activity: AgentSnapshot['activity']
	pendingApproval: AgentSnapshot['pendingApproval']
	usage: AgentSnapshot['usage']
	context: AgentSnapshot['context']
	lastTurn: AgentSnapshot['lastTurn']
	model: AgentSnapshot['model']
	environment: AgentSnapshot['environment']
	error: AgentSnapshot['error']
}

export function createSnapshot(state: SnapshotState): AgentSnapshot {
	return Object.freeze({
		status: state.status,
		messages: Object.freeze([...state.messages]),
		streaming: state.streaming ? Object.freeze({ ...state.streaming }) : null,
		activity: state.activity,
		pendingApproval: state.pendingApproval,
		usage: Object.freeze({ ...state.usage }),
		context: Object.freeze({ ...state.context, byRole: Object.freeze({ ...state.context.byRole }) }),
		lastTurn: state.lastTurn,
		model: state.model,
		environment: state.environment,
		error: state.error,
	})
}
