/**
 * 轨迹面板文案；数量类文案用函数，便于中英文各自组织
 */
export type TraceLocale = 'zh' | 'en'

export interface TraceLabels {
	title: string
	empty: string
	turn: string
	steps: (count: number) => string
	step: string
	prompt: string
	segments: (count: number) => string
	request: string
	response: string
	messages: (count: number) => string
	tools: (count: number) => string
	toolCalls: string
	reasoning: string
	content: string
	usage: string
	firstToken: string
	duration: string
	running: string
	done: string
	failed: string
	compression: string
	archived: (count: number) => string
	summary: string
	raw: string
	rawRequest: string
	rawResponse: string
	truncated: string
	error: string
	generation: string
	sources: Record<string, string>
	stopReasons: Record<string, string>
}

const zh: TraceLabels = {
	title: '轨迹',
	empty: '还没有轨迹',
	turn: '轮次',
	steps: (count) => `${count} 步`,
	step: '步',
	prompt: '系统提示词',
	segments: (count) => `${count} 段`,
	request: '请求',
	response: '响应',
	messages: (count) => `${count} 条消息`,
	tools: (count) => `${count} 个工具`,
	toolCalls: '工具调用',
	reasoning: '思考',
	content: '正文',
	usage: '用量',
	firstToken: '首字',
	duration: '耗时',
	running: '进行中',
	done: '完成',
	failed: '失败',
	compression: '上下文压缩',
	archived: (count) => `${count} 条归档`,
	summary: '摘要',
	raw: '原始数据',
	rawRequest: '原始请求',
	rawResponse: '原始响应',
	truncated: '已截断',
	error: '错误',
	generation: '生成参数',
	sources: { base: '基础', plugin: '插件', context: '上下文', 'code-sdk': 'Code SDK' },
	stopReasons: {
		completed: '完成',
		stopped: '中断',
		'max-steps': '步数上限',
		error: '出错',
	},
}

const en: TraceLabels = {
	title: 'Trace',
	empty: 'No trace yet',
	turn: 'Turn',
	steps: (count) => `${count} ${count === 1 ? 'step' : 'steps'}`,
	step: 'Step',
	prompt: 'System prompt',
	segments: (count) => `${count} ${count === 1 ? 'segment' : 'segments'}`,
	request: 'Request',
	response: 'Response',
	messages: (count) => `${count} ${count === 1 ? 'message' : 'messages'}`,
	tools: (count) => `${count} ${count === 1 ? 'tool' : 'tools'}`,
	toolCalls: 'Tool calls',
	reasoning: 'Reasoning',
	content: 'Content',
	usage: 'Usage',
	firstToken: 'First token',
	duration: 'Duration',
	running: 'Running',
	done: 'Done',
	failed: 'Failed',
	compression: 'Context compaction',
	archived: (count) => `${count} archived`,
	summary: 'Summary',
	raw: 'Raw',
	rawRequest: 'Raw request',
	rawResponse: 'Raw response',
	truncated: 'Truncated',
	error: 'Error',
	generation: 'Generation',
	sources: { base: 'Base', plugin: 'Plugin', context: 'Context', 'code-sdk': 'Code SDK' },
	stopReasons: {
		completed: 'Completed',
		stopped: 'Stopped',
		'max-steps': 'Max steps',
		error: 'Error',
	},
}

export function builtinTraceLabels(locale: TraceLocale): TraceLabels {
	return locale === 'en' ? en : zh
}
