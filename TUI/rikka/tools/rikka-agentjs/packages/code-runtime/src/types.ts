export type JsonValue = null | boolean | number | string | JsonValue[] | { [key: string]: JsonValue }

export type CodeRunErrorKind =
	| 'exception'
	| 'timeout'
	| 'abort'
	| 'worker-exit'
	| 'invalid-output'
	| 'output-limit'
	| 'tool-limit'
	| 'protocol'
	| 'sandbox-unavailable'

export interface CodeRunOutput {
	type: 'text'
	text: string
}

export interface CodeRunLimits {
	maxToolCalls?: number
	maxOutputBytes?: number
	maxValueBytes?: number
}

/** 运行时自述的默认执行约束，用于环境展示 */
export interface CodeRuntimeConstraints {
	timeoutMs?: number
	maxProgramBytes?: number
	limits?: CodeRunLimits
}

export type CodeBindingFunction = (args: unknown) => Promise<JsonValue>

/** 命名空间节点：叶子是方法，非叶子是子命名空间 */
export interface CodeBindingNamespace {
	[name: string]: CodeBindingFunction | CodeBindingNamespace
}

/** 程序绑定根：每个键是一个命名空间，如 tools、termgrid */
export type CodeBindings = Record<string, CodeBindingNamespace>

export interface CodeRunRequest {
	program: string
	bindings: CodeBindings
	signal?: AbortSignal
	timeoutMs?: number
	limits?: CodeRunLimits
	/** 程序内可读的 args 值；提供时才会注入 args 形参 */
	args?: JsonValue
	/** 每次成功调用向 output 追加一行 `全名: ok` */
	callOutput?: boolean
}

export interface CodeRunFailure {
	kind: CodeRunErrorKind
	message: string
}

export interface CodeRunResult {
	value?: JsonValue
	output: CodeRunOutput[]
	outputTruncated?: boolean
	error?: CodeRunFailure
}

export interface CodeRuntime {
	readonly language: 'javascript'
	readonly isolation: 'inline' | 'worker'
	readonly retainsState: boolean
	/** 默认执行约束；自定义运行时可以不声明 */
	readonly constraints?: CodeRuntimeConstraints
	run(request: CodeRunRequest): Promise<CodeRunResult>
	release?(owner: object): Promise<void>
	dispose(): Promise<void>
}
