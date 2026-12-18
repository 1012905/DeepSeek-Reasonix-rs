/**
 * Worker 侧入口：接收 run、把工具调用桥回 host、转发日志与结果
 */
import { parseHostToWorkerMessage } from './protocol'
import type { HostToWorkerMessage, WorkerToHostMessage } from './protocol'
import { OutputCollector, runSandbox } from './sandbox'
import type { CodeBindingFunction, JsonValue } from './types'

type RunMessage = Extract<HostToWorkerMessage, { type: 'run' }>
type Send = (message: WorkerToHostMessage) => void

interface WorkerScope {
	postMessage(message: WorkerToHostMessage): void
	addEventListener(type: 'message', listener: (event: MessageEvent) => void): void
}

interface PendingTool {
	resolve: (value: JsonValue) => void
	reject: (error: Error) => void
}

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

let running = false
let nextToolId = 1
const pending = new Map<number, PendingTool>()

function handleMessage(event: MessageEvent, send: Send): void {
	const message = parseHostToWorkerMessage(event.data)
	if (!message) {
		send({ type: 'error', kind: 'protocol', message: 'Invalid host message' })
		return
	}

	switch (message.type) {
		case 'run':
			if (running) {
				send({ type: 'error', kind: 'protocol', message: 'Duplicate run message' })
				return
			}
			running = true
			void execute(message, send)
			break
		case 'tool-result': {
			const tool = pending.get(message.id)
			if (!tool) {
				send({ type: 'error', kind: 'protocol', message: `Unknown tool response ${message.id}` })
				return
			}
			pending.delete(message.id)
			tool.resolve(message.value)
			break
		}
		case 'tool-error': {
			const tool = pending.get(message.id)
			if (!tool) {
				send({ type: 'error', kind: 'protocol', message: `Unknown tool response ${message.id}` })
				return
			}
			pending.delete(message.id)
			tool.reject(new Error(message.message))
			break
		}
	}
}

async function execute(message: RunMessage, send: Send): Promise<void> {
	const collector = new OutputCollector(message.limits.maxOutputBytes, (text) => {
		send({ type: 'log', text })
	})
	const bindings = Object.create(null) as Record<string, CodeBindingFunction>
	for (const name of message.bindings) {
		bindings[name] = (args) => callTool(name, args, send)
	}

	const result = await runSandbox({
		program: message.code,
		bindings,
		limits: message.limits,
		collector,
		args: message.args,
	})
	if (result.error) {
		send({ type: 'error', kind: result.error.kind, message: result.error.message })
		return
	}
	send({ type: 'done', ...(result.value === undefined ? {} : { value: result.value }) })
}

function callTool(name: string, args: unknown, send: Send): Promise<JsonValue> {
	let normalized: JsonValue | undefined
	if (args !== undefined) {
		let serialized: string | undefined
		try {
			serialized = JSON.stringify(args)
		} catch (error) {
			return Promise.reject(
				new Error(`Arguments for tool "${name}" are not JSON-serializable`, { cause: error })
			)
		}
		if (serialized === undefined) {
			return Promise.reject(new Error(`Arguments for tool "${name}" are not JSON-serializable`))
		}
		normalized = JSON.parse(serialized) as JsonValue
	}

	const id = nextToolId
	nextToolId += 1
	return new Promise<JsonValue>((resolve, reject) => {
		pending.set(id, { resolve, reject })
		send({
			type: 'tool',
			id,
			name,
			...(normalized === undefined ? {} : { args: normalized }),
		})
	})
}

function blockGlobals(): void {
	for (const name of BLOCKED_GLOBALS) {
		try {
			Object.defineProperty(globalThis, name, {
				value: undefined,
				writable: false,
				configurable: true,
			})
		} catch {
			// 生成代码按不可信输入处理，屏蔽失败时不阻断运行
		}
	}
}

function start(scope: WorkerScope): void {
	const send = scope.postMessage.bind(scope)
	blockGlobals()
	scope.addEventListener('message', (event) => handleMessage(event, send))
}

const scope = globalThis as unknown as Partial<WorkerScope>
if (typeof scope.postMessage === 'function' && typeof scope.addEventListener === 'function') {
	start(scope as WorkerScope)
}
