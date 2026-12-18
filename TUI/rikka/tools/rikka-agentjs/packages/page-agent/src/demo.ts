/**
 * IIFE demo：注入页面后提供最小输入与状态界面，仅用于演示
 */
import type { AgentActivity, AgentSnapshot } from '@rikka-agentjs/agent'

import { PageAgent } from './PageAgent'

const CAPABILITIES = {
	tools: true,
	streaming: true,
	reasoning: false,
	namedToolChoice: true,
	contextWindow: 128_000,
	vision: false,
}

function readParams(): URLSearchParams {
	const script = document.currentScript
	return script instanceof HTMLScriptElement && script.src
		? new URL(script.src).searchParams
		: new URLSearchParams()
}

const params = readParams()
const autoInit = params.get('autoInit') !== 'false'
const globalConfig = window.rikkaAgentjsConfig ?? {}
const llmConfig = {
	model: params.get('model') ?? globalConfig.model ?? '',
	baseURL: params.get('baseURL') ?? globalConfig.baseURL ?? '',
	apiKey: params.get('apiKey') ?? globalConfig.apiKey ?? '',
}

function styled<K extends keyof HTMLElementTagNameMap>(
	tag: K,
	style: Partial<CSSStyleDeclaration>,
	text?: string
): HTMLElementTagNameMap[K] {
	const node = document.createElement(tag)
	Object.assign(node.style, style)
	if (text !== undefined) node.textContent = text
	return node
}

function activityLabel(snapshot: AgentSnapshot): string {
	if (snapshot.status === 'idle') {
		return snapshot.lastTurn ? '空闲' : '待命'
	}
	const activity: AgentActivity | null = snapshot.activity
	switch (activity?.type) {
		case 'thinking':
			return '思考中'
		case 'executing':
			return `执行 ${activity.tool}`
		case 'executed':
			return `完成 ${activity.tool}`
		case 'retrying':
			return `重试 ${activity.attempt}/${activity.maxAttempts}`
		case 'compressing':
			return '压缩上下文'
		case 'warning':
		case 'error':
			return activity.message
		default:
			return '运行中'
	}
}

function mount(): void {
	const panel = styled('div', {
		position: 'fixed',
		right: '16px',
		bottom: '16px',
		width: '340px',
		zIndex: '2147483643',
		display: 'flex',
		flexDirection: 'column',
		gap: '8px',
		padding: '12px',
		borderRadius: '12px',
		border: '1px solid rgba(0, 0, 0, 0.12)',
		background: '#ffffff',
		boxShadow: '0 8px 32px rgba(0, 0, 0, 0.18)',
		fontFamily: 'system-ui, -apple-system, sans-serif',
		fontSize: '13px',
		color: '#1f2328',
	})
	panel.setAttribute('data-rikka-agentjs-ignore', 'true')

	const header = styled('div', {
		display: 'flex',
		alignItems: 'center',
		justifyContent: 'space-between',
		gap: '8px',
	})
	header.append(
		styled('strong', { fontSize: '13px' }, 'Rikka AgentJS'),
		styled('span', { fontSize: '12px', color: '#6b7280' }, '待命')
	)
	const status = header.lastElementChild as HTMLSpanElement

	const log = styled('div', {
		display: 'flex',
		flexDirection: 'column',
		gap: '6px',
		minHeight: '32px',
		maxHeight: '180px',
		overflowY: 'auto',
		padding: '8px',
		borderRadius: '8px',
		background: '#f6f8fa',
		whiteSpace: 'pre-wrap',
		wordBreak: 'break-word',
		fontSize: '12px',
		lineHeight: '1.5',
	})

	const input = styled('textarea', {
		width: '100%',
		height: '56px',
		resize: 'none',
		boxSizing: 'border-box',
		padding: '8px',
		borderRadius: '8px',
		border: '1px solid rgba(0, 0, 0, 0.16)',
		fontFamily: 'inherit',
		fontSize: '13px',
	})
	input.placeholder = '描述你想在当前页面完成的任务'

	const actions = styled('div', {
		display: 'flex',
		justifyContent: 'flex-end',
		gap: '8px',
	})

	const createButton = (label: string, primary: boolean) =>
		styled(
			'button',
			{
				padding: '6px 14px',
				borderRadius: '8px',
				border: `1px solid ${primary ? '#1f6feb' : 'rgba(0, 0, 0, 0.16)'}`,
				background: primary ? '#1f6feb' : '#ffffff',
				color: primary ? '#ffffff' : '#1f2328',
				fontFamily: 'inherit',
				fontSize: '12px',
				cursor: 'pointer',
			},
			label
		)

	const sendButton = createButton('发送', true)
	const stopButton = createButton('停止', false)
	stopButton.disabled = true
	actions.append(stopButton, sendButton)

	panel.append(header, log, input, actions)
	document.body.appendChild(panel)

	const appendLog = (text: string) => {
		log.appendChild(styled('div', {}, text))
		log.scrollTop = log.scrollHeight
	}

	const configured = Boolean(llmConfig.model && llmConfig.baseURL)
	if (!configured) {
		appendLog('缺少配置：请在脚本 URL 上提供 model 与 baseURL 参数')
	}

	let agent: PageAgent | null = null
	let running = false

	const ensureAgent = () => {
		if (agent) return agent
		if (!configured) return null

		window.rikkaAgentjs?.dispose()
		agent = new PageAgent({
			llm: {
				...llmConfig,
				capabilities: { ...CAPABILITIES },
			},
			enableMask: true,
			stream: true,
		})
		window.rikkaAgentjs = agent
		agent.subscribe((snapshot) => {
			running = snapshot.status === 'running'
			status.textContent = activityLabel(snapshot)
			status.style.color = running ? '#1f6feb' : '#6b7280'
			sendButton.disabled = running
			stopButton.disabled = !running
		})
		return agent
	}

	const send = async () => {
		const text = input.value.trim()
		if (!text || running) return
		if (!configured) {
			appendLog('缺少配置：请在脚本 URL 上提供 model 与 baseURL 参数')
			return
		}

		const instance = ensureAgent()
		if (!instance) return

		input.value = ''
		appendLog(`你：${text}`)
		try {
			const result = await instance.send(text)
			appendLog(`Agent：${result.message}`)
		} catch (error) {
			appendLog(`错误：${error instanceof Error ? error.message : String(error)}`)
		}
	}

	sendButton.addEventListener('click', () => void send())
	stopButton.addEventListener('click', () => agent?.stop())
	if (configured) ensureAgent()
	input.addEventListener('keydown', (event) => {
		if (event.key === 'Enter' && !event.shiftKey) {
			event.preventDefault()
			void send()
		}
	})
}

if (autoInit) {
	if (document.body) mount()
	else document.addEventListener('DOMContentLoaded', mount, { once: true })
}
