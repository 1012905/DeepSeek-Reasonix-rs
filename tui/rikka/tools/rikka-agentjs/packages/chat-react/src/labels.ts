/**
 * 内置文案；`locale` 选默认语言，`labels` 可逐项覆盖
 */
import type { ChatNotice, SettingsIssueCode } from '@rikka-agentjs/chat-core'

export type ChatLocale = 'zh' | 'en'

export interface ChatLabels {
	title: string
	sessions: string
	unread: string
	newSession: string
	deleteSession: string
	deleteSessionEmpty: string
	deleteSessionLast: string
	deleteSessionRunning: string
	empty: string
	placeholder: string
	busyPlaceholder: string
	send: string
	stop: string
	provider: string
	addProvider: string
	providerName: string
	editProvider: string
	providerListHint: string
	baseURLMissing: string
	apiKeyMissing: string
	delete: string
	save: string
	addModel: string
	fetchModels: string
	fetchingModels: string
	modelEmpty: string
	providerEmpty: string
	fetchFailed: string
	fetchEmpty: string
	fetchBaseURLRequired: string
	reasoningLevelList: string
	addReasoningLevel: string
	remove: string
	removeAttachment: string
	messageFromUser: string
	messageFromAssistant: string
	reasoning: string
	reasoningLive: string
	summary: string
	interrupted: string
	toolPending: string
	toolDone: string
	toolFailed: string
	toolResult: string
	copy: string
	copied: string
	edit: string
	editing: string
	cancel: string
	retry: string
	context: string
	compress: string
	clear: string
	settings: string
	settingsTitle: string
	back: string
	baseURL: string
	model: string
	apiKey: string
	apiKeyConfigured: string
	apiKeyPlaceholder: string
	contextWindow: string
	maxTokens: string
	temperature: string
	reasoningLevel: string
	capabilities: string
	tools: string
	namedToolChoice: string
	streaming: string
	vision: string
	replayReasoning: string
	environment: string
	environmentTitle: string
	environmentPresentation: string
	environmentPresentationNative: string
	environmentPresentationCode: string
	environmentTools: string
	environmentModelFacing: string
	environmentCodeCallable: string
	environmentCodeCallableEmpty: string
	environmentToolsEmpty: string
	environmentToolReadOnly: string
	environmentToolDestructive: string
	environmentToolApproval: string
	environmentCode: string
	environmentCodeLanguage: string
	environmentCodeIsolation: string
	environmentCodeRetainsState: string
	environmentCodeBindings: string
	environmentCodeNamespaces: string
	environmentCodeConstraints: string
	environmentCodeTimeout: string
	environmentCodeProgramBytes: string
	environmentCodeToolCalls: string
	environmentCodeOutputBytes: string
	environmentCodeValueBytes: string
	environmentCodeUndeclared: string
	environmentCodeApi: string
	environmentRuntime: string
	environmentMaxSteps: string
	environmentCompressionThreshold: string
	environmentCompressionKeep: string
	environmentPlugins: string
	environmentPluginPrompt: string
	environmentPluginTools: string
	environmentPluginContext: string
	environmentContexts: string
	environmentPrompt: string
	environmentPromptHint: string
	environmentPromptEmpty: string
	environmentPromptChars: string
	environmentYes: string
	environmentNo: string
	dismiss: string
	jumpToLatest: string
	noticeCompressEmpty: string
	noticeAttachmentCount: string
	noticeAttachmentType: string
	noticeAttachmentSize: string
	noticeAttachmentFailed: string
	noticeActionFailed: string
	reasoningLevels: Record<string, string>
	issues: Record<SettingsIssueCode, string>
}

const zh: ChatLabels = {
	title: '对话',
	sessions: '会话列表',
	unread: '未读',
	newSession: '新建会话',
	deleteSession: '删除会话',
	deleteSessionEmpty: '空会话不能删除',
	deleteSessionLast: '最后一个会话不能删除',
	deleteSessionRunning: '运行中的会话不能删除',
	empty: '还没有消息',
	placeholder: '输入消息',
	busyPlaceholder: '正在回复…',
	send: '发送',
	stop: '停止',
	provider: '供应商',
	addProvider: '新增供应商',
	providerName: '供应商名称',
	editProvider: '编辑供应商',
	providerListHint: '填入各供应商的 API 密钥即可使用其模型',
	baseURLMissing: '未填写接口地址',
	apiKeyMissing: '未配置',
	delete: '删除',
	save: '保存',
	addModel: '新增模型',
	fetchModels: '拉取模型',
	fetchingModels: '拉取中…',
	modelEmpty: '还没有模型，先新增或拉取',
	providerEmpty: '还没有供应商，先新增一个',
	fetchFailed: '拉取失败',
	fetchEmpty: '没有拉到新模型',
	fetchBaseURLRequired: '先填写接口地址',
	reasoningLevelList: '推理等级',
	addReasoningLevel: '添加',
	remove: '移除',
	removeAttachment: '移除',
	messageFromUser: '用户消息',
	messageFromAssistant: '助手消息',
	reasoning: '思考过程',
	reasoningLive: '思考中',
	summary: '上下文摘要',
	interrupted: '已中断',
	toolPending: '执行中',
	toolDone: '完成',
	toolFailed: '失败',
	toolResult: '结果',
	copy: '复制',
	copied: '已复制',
	edit: '编辑',
	editing: '编辑后重发',
	cancel: '取消',
	retry: '重试',
	context: '上下文',
	compress: '压缩',
	clear: '清空',
	settings: '设置',
	settingsTitle: '模型设置',
	back: '返回',
	baseURL: '接口地址',
	model: '模型',
	apiKey: 'API Key',
	apiKeyConfigured: '已配置',
	apiKeyPlaceholder: 'sk-…',
	contextWindow: '上下文窗口',
	maxTokens: '最大输出',
	temperature: '温度',
	reasoningLevel: '思考等级',
	capabilities: '模型能力',
	tools: '工具调用',
	namedToolChoice: '具名工具选择',
	streaming: '流式输出',
	vision: '图片输入',
	replayReasoning: '回传思考',
	environment: '环境',
	environmentTitle: '运行环境',
	environmentPresentation: '呈现方式',
	environmentPresentationNative: '工具直连',
	environmentPresentationCode: '代码执行',
	environmentTools: '工具',
	environmentModelFacing: '模型可见',
	environmentCodeCallable: '代码内可调用',
	environmentCodeCallableEmpty: '没有可调用工具',
	environmentToolsEmpty: '没有注册工具',
	environmentToolReadOnly: '只读',
	environmentToolDestructive: '破坏性',
	environmentToolApproval: '需审批',
	environmentCode: '代码执行环境',
	environmentCodeLanguage: '语言',
	environmentCodeIsolation: '隔离',
	environmentCodeRetainsState: '保留状态',
	environmentCodeBindings: '可调用方法',
	environmentCodeNamespaces: '命名空间',
	environmentCodeConstraints: '执行限额',
	environmentCodeTimeout: '超时',
	environmentCodeProgramBytes: '程序大小',
	environmentCodeToolCalls: '工具调用',
	environmentCodeOutputBytes: '输出',
	environmentCodeValueBytes: '返回值',
	environmentCodeUndeclared: '运行时未声明',
	environmentCodeApi: '程序内 API',
	environmentRuntime: '运行参数',
	environmentMaxSteps: '单轮最大步数',
	environmentCompressionThreshold: '触发阈值',
	environmentCompressionKeep: '保留轮数',
	environmentPlugins: '插件',
	environmentPluginPrompt: '提示词',
	environmentPluginTools: '工具',
	environmentPluginContext: '动态上下文',
	environmentContexts: '上下文源',
	environmentPrompt: '系统提示词',
	environmentPromptHint: '最近一次请求',
	environmentPromptEmpty: '首次请求后显示',
	environmentPromptChars: '字',
	environmentYes: '开',
	environmentNo: '关',
	dismiss: '关闭',
	jumpToLatest: '回到最新',
	noticeCompressEmpty: '没有可压缩的轮次',
	noticeAttachmentCount: '图片数量已达上限',
	noticeAttachmentType: '只支持图片文件',
	noticeAttachmentSize: '图片超过大小限制',
	noticeAttachmentFailed: '图片读取失败',
	noticeActionFailed: '操作失败',
	reasoningLevels: { '': '默认', none: '关闭', low: '低', medium: '中', high: '高' },
	issues: {
		'baseURL-invalid': '需要 http 或 https 地址',
		'model-required': '模型名不能为空',
		'context-window-invalid': '上下文窗口必须是正整数',
		'max-tokens-invalid': '最大输出必须是正整数',
		'max-tokens-over-context': '最大输出不能超过上下文窗口',
		'temperature-invalid': '温度需在 0 到 2 之间',
	},
}

const en: ChatLabels = {
	title: 'Chat',
	sessions: 'Chats',
	unread: 'Unread',
	newSession: 'New chat',
	deleteSession: 'Delete chat',
	deleteSessionEmpty: 'Empty chat cannot be deleted',
	deleteSessionLast: 'The last chat cannot be deleted',
	deleteSessionRunning: 'A running chat cannot be deleted',
	empty: 'No messages yet',
	placeholder: 'Send a message',
	busyPlaceholder: 'Replying…',
	send: 'Send',
	stop: 'Stop',
	provider: 'Provider',
	addProvider: 'Add provider',
	providerName: 'Provider name',
	editProvider: 'Edit provider',
	providerListHint: 'Enter an API key for each provider to use its models',
	baseURLMissing: 'No base URL yet',
	apiKeyMissing: 'Not configured',
	delete: 'Delete',
	save: 'Save',
	addModel: 'Add model',
	fetchModels: 'Fetch models',
	fetchingModels: 'Fetching…',
	modelEmpty: 'No models yet, add one or fetch from the provider',
	providerEmpty: 'No providers yet, add one first',
	fetchFailed: 'Fetch failed',
	fetchEmpty: 'No new models returned',
	fetchBaseURLRequired: 'Enter a base URL first',
	reasoningLevelList: 'Reasoning levels',
	addReasoningLevel: 'Add',
	remove: 'Remove',
	removeAttachment: 'Remove',
	messageFromUser: 'User message',
	messageFromAssistant: 'Assistant message',
	reasoning: 'Reasoning',
	reasoningLive: 'Thinking',
	summary: 'Context summary',
	interrupted: 'Interrupted',
	toolPending: 'Running',
	toolDone: 'Done',
	toolFailed: 'Failed',
	toolResult: 'Result',
	copy: 'Copy',
	copied: 'Copied',
	edit: 'Edit',
	editing: 'Edit and resend',
	cancel: 'Cancel',
	retry: 'Retry',
	context: 'Context',
	compress: 'Compact',
	clear: 'Clear',
	settings: 'Settings',
	settingsTitle: 'Model settings',
	back: 'Back',
	baseURL: 'Base URL',
	model: 'Model',
	apiKey: 'API key',
	apiKeyConfigured: 'Configured',
	apiKeyPlaceholder: 'sk-…',
	contextWindow: 'Context window',
	maxTokens: 'Max output',
	temperature: 'Temperature',
	reasoningLevel: 'Reasoning',
	capabilities: 'Capabilities',
	tools: 'Tool calls',
	namedToolChoice: 'Named tool choice',
	streaming: 'Streaming',
	vision: 'Image input',
	replayReasoning: 'Replay reasoning',
	environment: 'Environment',
	environmentTitle: 'Runtime environment',
	environmentPresentation: 'Presentation',
	environmentPresentationNative: 'Tool calls',
	environmentPresentationCode: 'Code execution',
	environmentTools: 'Tools',
	environmentModelFacing: 'Model-facing',
	environmentCodeCallable: 'Callable in code',
	environmentCodeCallableEmpty: 'No callable tools',
	environmentToolsEmpty: 'No tools registered',
	environmentToolReadOnly: 'Read-only',
	environmentToolDestructive: 'Destructive',
	environmentToolApproval: 'Needs approval',
	environmentCode: 'Code runtime',
	environmentCodeLanguage: 'Language',
	environmentCodeIsolation: 'Isolation',
	environmentCodeRetainsState: 'Retains state',
	environmentCodeBindings: 'Bindings',
	environmentCodeNamespaces: 'Namespaces',
	environmentCodeConstraints: 'Limits',
	environmentCodeTimeout: 'Timeout',
	environmentCodeProgramBytes: 'Program size',
	environmentCodeToolCalls: 'Tool calls',
	environmentCodeOutputBytes: 'Output',
	environmentCodeValueBytes: 'Return value',
	environmentCodeUndeclared: 'Not declared by runtime',
	environmentCodeApi: 'Program API',
	environmentRuntime: 'Runtime settings',
	environmentMaxSteps: 'Max steps per turn',
	environmentCompressionThreshold: 'Compact threshold',
	environmentCompressionKeep: 'Recent turns kept',
	environmentPlugins: 'Plugins',
	environmentPluginPrompt: 'Prompt',
	environmentPluginTools: 'Tools',
	environmentPluginContext: 'Dynamic context',
	environmentContexts: 'Context sources',
	environmentPrompt: 'System prompt',
	environmentPromptHint: 'Last request',
	environmentPromptEmpty: 'Available after the first request',
	environmentPromptChars: 'chars',
	environmentYes: 'On',
	environmentNo: 'Off',
	dismiss: 'Dismiss',
	jumpToLatest: 'Jump to latest',
	noticeCompressEmpty: 'Nothing left to compact',
	noticeAttachmentCount: 'Image limit reached',
	noticeAttachmentType: 'Only image files are supported',
	noticeAttachmentSize: 'Image exceeds the size limit',
	noticeAttachmentFailed: 'Failed to read image',
	noticeActionFailed: 'Action failed',
	reasoningLevels: { '': 'Default', none: 'Off', low: 'Low', medium: 'Medium', high: 'High' },
	issues: {
		'baseURL-invalid': 'Requires an http or https URL',
		'model-required': 'Model name is required',
		'context-window-invalid': 'Context window must be a positive integer',
		'max-tokens-invalid': 'Max output must be a positive integer',
		'max-tokens-over-context': 'Max output cannot exceed the context window',
		'temperature-invalid': 'Temperature must be between 0 and 2',
	},
}

export function builtinLabels(locale: ChatLocale): ChatLabels {
	return locale === 'en' ? en : zh
}

/** 档位名优先用调用方给的 label，其次查内置表，最后原样显示 */
export function reasoningLabel(
	labels: ChatLabels,
	option: { value: string; label?: string }
): string {
	return option.label ?? labels.reasoningLevels[option.value] ?? option.value
}

export function describeNotice(notice: ChatNotice, labels: ChatLabels): string {
	switch (notice.code) {
		case 'compress-empty':
			return labels.noticeCompressEmpty
		case 'invalid-settings':
			return labels.issues[notice.reason]
		case 'attachment-rejected': {
			if (notice.reason === 'count') return labels.noticeAttachmentCount
			const base =
				notice.reason === 'type' ? labels.noticeAttachmentType : labels.noticeAttachmentSize
			return notice.detail ? `${base} (${notice.detail})` : base
		}
		case 'attachment-failed':
			return `${labels.noticeAttachmentFailed} (${notice.detail})`
		case 'action-failed':
			return `${labels.noticeActionFailed} (${notice.detail})`
	}
}
