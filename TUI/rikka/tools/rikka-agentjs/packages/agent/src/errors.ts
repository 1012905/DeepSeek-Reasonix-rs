/**
 * Agent 构造与调度错误；运行期错误写入 snapshot，不从 send 抛出
 */

export class AgentError extends Error {
	constructor(message: string) {
		super(message)
		this.name = 'AgentError'
	}
}

export class AgentBusyError extends AgentError {
	constructor(message = 'Agent is running a turn') {
		super(message)
		this.name = 'AgentBusyError'
	}
}

export class AgentDisposedError extends AgentError {
	constructor(message = 'Agent has been disposed') {
		super(message)
		this.name = 'AgentDisposedError'
	}
}
