import type { AgentMessage } from '@rikka-agentjs/agent'

const startedAt = Date.now()

function minutesAgo(minutes: number): number {
	return startedAt - minutes * 60_000
}

/** 打开页面即可看到的种子对话：一轮 Markdown 正文、一轮带思考与工具调用 */
export const SEED_MESSAGES: AgentMessage[] = [
	{
		id: 'seed-user-1',
		role: 'user',
		content: '这个对话面板默认包含哪些部分？',
		createdAt: minutesAgo(4),
	},
	{
		id: 'seed-assistant-1',
		role: 'assistant',
		reasoning: [
			'问的是默认构成，不要先讲定制能力',
			'按从上到下的顺序列四块，再补一句正文与条目的渲染规则',
		].join('\n'),
		content: [
			'## 默认结构',
			'',
			'`ChatPanel` 是单列布局：左侧 36px 图标轨，主列从上到下依次是：',
			'',
			'| 区域 | 内容 |',
			'| --- | --- |',
			'| 标题栏 | 标题与右上角清空 |',
			'| 消息流 | 用户、助手、思考与工具卡 |',
			'| 输入区 | 模型、思考档位与发送 |',
			'| 底栏 | 上下文占用与压缩 |',
			'',
			'- [x] 模型选择在发送按钮左侧，思考档位收在二级菜单',
			'- [x] 设置与环境打开时替换消息流',
			'- [ ] 左轨对话按钮回到消息流',
		].join('\n'),
		createdAt: minutesAgo(3),
	},
	{
		id: 'seed-user-2',
		role: 'user',
		content: '主题怎么改？不想改组件源码。',
		createdAt: minutesAgo(2),
	},
	{
		id: 'seed-assistant-2',
		role: 'assistant',
		reasoning: '覆盖方式先给 CSS 变量，再给选择器与 className，不引入 theme.css 的情况也要提。',
		content: null,
		toolCalls: [
			{
				id: 'seed-call-1',
				name: 'read_file',
				arguments: '{"path":"packages/chat-react/theme.css"}',
			},
		],
		createdAt: minutesAgo(1),
	},
	{
		id: 'seed-tool-1',
		role: 'tool',
		toolCallId: 'seed-call-1',
		content: [
			'.rk-chat {',
			'  --rk-bg: #0b0f13;',
			'  --rk-surface: #0e151b;',
			'  --rk-accent: #5fd3e6;',
			'  --rk-radius: 4px;',
			'}',
		].join('\n'),
		createdAt: minutesAgo(1),
	},
	{
		id: 'seed-assistant-3',
		role: 'assistant',
		content: [
			'只覆盖 CSS 变量就够了：把 `--rk-accent`、`--rk-radius`、`--rk-surface` 换成自己的值。',
			'',
			'```css',
			'.rk-chat {',
			'	--rk-bg: #0b0f13;',
			'	--rk-surface: #0e151b;',
			'	--rk-accent: #5fd3e6;',
			'	--rk-radius: 4px;',
			'}',
			'```',
			'',
			'变量都挂在 `.rk-chat` 上，宿主包裹层不会影响它；`theme="dark"` 只是切同一组变量的暗色取值。需要更细的控制时，再用 `.rk-chat__xxx` 选择器或给 `ChatPanel` 传 `className`；完全不引入 `theme.css` 时，组件只剩结构类名，样式可以整套自己写。',
		].join('\n'),
		createdAt: startedAt,
	},
]
