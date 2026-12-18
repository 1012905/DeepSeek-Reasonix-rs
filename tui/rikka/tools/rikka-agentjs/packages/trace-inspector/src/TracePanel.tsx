import type {
	Agent,
	AgentMessage,
	AgentTrace,
	TraceCompression,
	TraceStep,
	TraceToolCall,
	TraceTurn,
} from '@rikka-agentjs/agent'
import { useCallback, useMemo, useState, useSyncExternalStore, type ReactNode } from 'react'

import { builtinTraceLabels, type TraceLabels, type TraceLocale } from './labels'

export interface TracePanelProps {
	agent: Agent
	locale?: TraceLocale
	labels?: Partial<TraceLabels>
	/** 只在 `.rk-trace` 上强制主题，默认浅色 */
	theme?: 'light' | 'dark'
	className?: string
}

/** 轨迹面板：按轮次 / 步 / 工具三级展开，含提示词来源、用量与原始 wire */
export function TracePanel({
	agent,
	locale = 'zh',
	labels: overrides,
	theme,
	className,
}: TracePanelProps) {
	const labels = useMemo(
		() => ({ ...builtinTraceLabels(locale), ...overrides }),
		[locale, overrides]
	)
	const trace = useTrace(agent)
	const stepCount = trace.turns.reduce((total, turn) => total + turn.steps.length, 0)

	return (
		<section className={cx('rk-trace', className)} data-rk-theme={theme}>
			<header className="rk-trace__head">
				<span className="rk-trace__title">{labels.title}</span>
				<span className="rk-trace__count">{labels.steps(stepCount)}</span>
			</header>
			{trace.turns.length === 0 ? (
				<p className="rk-trace__empty">{labels.empty}</p>
			) : (
				<ol className="rk-trace__turns">
					{trace.turns.map((turn, index) => (
						<TraceTurnView
							key={turn.id}
							turn={turn}
							labels={labels}
							defaultOpen={index === trace.turns.length - 1}
						/>
					))}
				</ol>
			)}
		</section>
	)
}

function useTrace(agent: Agent): AgentTrace {
	const subscribe = useCallback(
		(onChange: () => void) => agent.subscribeTrace(onChange),
		[agent]
	)
	const getSnapshot = useCallback(() => agent.trace, [agent])
	return useSyncExternalStore(subscribe, getSnapshot, getSnapshot)
}

function TraceTurnView({
	turn,
	labels,
	defaultOpen,
}: {
	turn: TraceTurn
	labels: TraceLabels
	defaultOpen: boolean
}) {
	const [open, setOpen] = useState(defaultOpen)
	const state = turn.result?.stopReason ?? 'running'
	const stateLabel = turn.result
		? labels.stopReasons[turn.result.stopReason] ?? turn.result.stopReason
		: labels.running

	return (
		<li className="rk-trace__turn" data-state={state}>
			<button
				type="button"
				className="rk-trace__turn-head"
				aria-expanded={open}
				onClick={() => setOpen((value) => !value)}
			>
				<span className="rk-trace__turn-index">
					{labels.turn} #{turn.index + 1}
				</span>
				<span className="rk-trace__meta">{labels.steps(turn.steps.length)}</span>
				<span className="rk-trace__meta">
					{labels.duration}: {formatDuration(turn.startedAt, turn.endedAt)}
				</span>
				<span className="rk-trace__chip" data-tone={state === 'error' ? 'error' : undefined}>
					{stateLabel}
				</span>
			</button>
			{open && (
				<ol className="rk-trace__steps">
					{turn.steps.map((step, index) => (
						<TraceStepView
							key={step.id}
							step={step}
							labels={labels}
							defaultOpen={index === turn.steps.length - 1}
						/>
					))}
				</ol>
			)}
		</li>
	)
}

function TraceStepView({
	step,
	labels,
	defaultOpen,
}: {
	step: TraceStep
	labels: TraceLabels
	defaultOpen: boolean
}) {
	const [open, setOpen] = useState(defaultOpen)
	const state = step.error ? 'error' : step.response ? 'done' : 'running'
	const firstToken =
		step.timing.firstTokenAt !== undefined
			? step.timing.firstTokenAt - step.startedAt
			: undefined

	return (
		<li className="rk-trace__step" data-state={state}>
			<button
				type="button"
				className="rk-trace__step-head"
				aria-expanded={open}
				onClick={() => setOpen((value) => !value)}
			>
				<span className="rk-trace__step-index">
					{labels.step} #{step.index + 1}
				</span>
				<span className="rk-trace__meta">
					{labels.messages(step.request.messages.length)}
				</span>
				<span className="rk-trace__meta">{labels.tools(step.request.toolCount)}</span>
				{step.response && (
					<span className="rk-trace__meta">
						{labels.usage}: {step.response.usage.totalTokens}
					</span>
				)}
				{firstToken !== undefined && (
					<span className="rk-trace__meta">
						{labels.firstToken}: {formatMs(firstToken)}
					</span>
				)}
				<span className="rk-trace__meta">
					{labels.duration}: {formatDuration(step.startedAt, step.endedAt)}
				</span>
				{step.response && <span className="rk-trace__chip">{step.response.finishReason}</span>}
				{step.error && (
					<span className="rk-trace__chip" data-tone="error">
						{labels.error}
					</span>
				)}
			</button>

			{open && (
				<div className="rk-trace__step-body">
					{step.prompt.segments.length > 0 && (
						<div className="rk-trace__block">
							<div className="rk-trace__block-head">
								<span className="rk-trace__label">{labels.prompt}</span>
								<span className="rk-trace__meta">
									{labels.segments(step.prompt.segments.length)}
								</span>
							</div>
							{step.prompt.segments.map((segment, index) => (
								<div className="rk-trace__segment" key={`${segment.source}-${index}`}>
									<span className="rk-trace__chip" data-tone="source">
										{labels.sources[segment.source] ?? segment.source}
									</span>
									<span className="rk-trace__segment-label">{segment.label}</span>
									<pre className="rk-trace__pre">{segment.text}</pre>
								</div>
							))}
						</div>
					)}

					<div className="rk-trace__row">
						<span className="rk-trace__label">{labels.request}</span>
						<code>{labels.messages(step.request.messages.length)}</code>
						<code>{labels.tools(step.request.toolCount)}</code>
						{step.request.generation && (
							<code>
								{labels.generation} {JSON.stringify(step.request.generation)}
							</code>
						)}
					</div>

					{step.response && (
						<div className="rk-trace__block">
							<div className="rk-trace__block-head">
								<span className="rk-trace__label">{labels.response}</span>
								<code>
									{labels.usage}: {step.response.usage.promptTokens}+
									{step.response.usage.completionTokens}
								</code>
							</div>
							{step.response.content !== null && step.response.content !== '' && (
								<pre className="rk-trace__pre">{step.response.content}</pre>
							)}
							{step.response.reasoning && (
								<Section title={labels.reasoning} labels={labels}>
									<pre className="rk-trace__pre">{step.response.reasoning}</pre>
								</Section>
							)}
							{step.response.toolCalls.length > 0 && (
								<ul className="rk-trace__calls">
									{step.response.toolCalls.map((call) => (
										<li key={call.id}>
											<code>{call.name}</code>
											<span className="rk-trace__meta">{call.arguments}</span>
										</li>
									))}
								</ul>
							)}
						</div>
					)}

					{step.toolCalls.length > 0 && (
						<div className="rk-trace__block">
							<div className="rk-trace__block-head">
								<span className="rk-trace__label">{labels.toolCalls}</span>
								<span className="rk-trace__meta">{labels.tools(step.toolCalls.length)}</span>
							</div>
							<TraceTools calls={step.toolCalls} labels={labels} />
						</div>
					)}

					{step.compression && (
						<TraceCompressionView compression={step.compression} labels={labels} />
					)}

					{step.error && (
						<div className="rk-trace__error">
							<strong>{labels.error}</strong>
							<span>
								{step.error.code}: {step.error.message}
							</span>
						</div>
					)}

					{(step.rawRequest || step.rawResponse) && (
						<div className="rk-trace__block">
							<span className="rk-trace__label">{labels.raw}</span>
							{step.rawRequest && (
								<Section
									title={labels.rawRequest}
									truncated={step.rawRequest.truncated}
									labels={labels}
								>
									<pre className="rk-trace__pre">{step.rawRequest.text}</pre>
								</Section>
							)}
							{step.rawResponse && (
								<Section
									title={labels.rawResponse}
									truncated={step.rawResponse.truncated}
									labels={labels}
								>
									<pre className="rk-trace__pre">{step.rawResponse.text}</pre>
								</Section>
							)}
						</div>
					)}
				</div>
			)}
		</li>
	)
}

function TraceTools({ calls, labels }: { calls: readonly TraceToolCall[]; labels: TraceLabels }) {
	const ids = new Set(calls.map((call) => call.id))
	const children = new Map<string, TraceToolCall[]>()
	const roots: TraceToolCall[] = []

	for (const call of calls) {
		if (call.parentId && ids.has(call.parentId)) {
			const list = children.get(call.parentId) ?? []
			list.push(call)
			children.set(call.parentId, list)
		} else {
			roots.push(call)
		}
	}

	return (
		<ul className="rk-trace__tools">
			{roots.map((call) => (
				<TraceTool
					key={call.id}
					call={call}
					childrenMap={children}
					labels={labels}
					depth={0}
				/>
			))}
		</ul>
	)
}

function TraceTool({
	call,
	childrenMap,
	labels,
	depth,
}: {
	call: TraceToolCall
	childrenMap: Map<string, TraceToolCall[]>
	labels: TraceLabels
	depth: number
}) {
	const state = call.isError ? 'error' : call.endedAt === undefined ? 'running' : 'done'
	const children = childrenMap.get(call.id) ?? []
	const stateLabel =
		state === 'done' ? labels.done : state === 'error' ? labels.failed : labels.running

	return (
		<li
			className="rk-trace__tool"
			data-state={state}
			style={{ marginLeft: `${depth * 14}px` }}
		>
			<div className="rk-trace__tool-head">
				<code className="rk-trace__tool-name">{call.name}</code>
				{call.nested && <span className="rk-trace__chip">nested</span>}
				<span className="rk-trace__meta">{formatMs(call.durationMs)}</span>
				<span className="rk-trace__meta">{stateLabel}</span>
			</div>
			<pre className="rk-trace__pre">{formatArguments(call.args)}</pre>
			{call.content !== undefined && (
				<Section title={labels.response} labels={labels}>
					<pre className="rk-trace__pre">{call.content}</pre>
				</Section>
			)}
			{children.length > 0 && (
				<ul className="rk-trace__tools">
					{children.map((child) => (
						<TraceTool
							key={child.id}
							call={child}
							childrenMap={childrenMap}
							labels={labels}
							depth={depth + 1}
						/>
					))}
				</ul>
			)}
		</li>
	)
}

function TraceCompressionView({
	compression,
	labels,
}: {
	compression: TraceCompression
	labels: TraceLabels
}) {
	return (
		<div className="rk-trace__block">
			<div className="rk-trace__block-head">
				<span className="rk-trace__label">{labels.compression}</span>
				<code>
					{compression.beforeTokens} → {compression.afterTokens}
				</code>
				<span className="rk-trace__meta">{labels.archived(compression.archived.length)}</span>
			</div>
			<Section title={labels.summary} labels={labels}>
				<pre className="rk-trace__pre">{compression.summary}</pre>
			</Section>
			{compression.archived.length > 0 && (
				<Section title={labels.archived(compression.archived.length)} labels={labels}>
					<ul className="rk-trace__messages">
						{compression.archived.map((message) => (
							<li key={message.id}>
								<span className="rk-trace__chip">{message.role}</span>
								<span>{describeMessage(message)}</span>
							</li>
						))}
					</ul>
				</Section>
			)}
		</div>
	)
}

function Section({
	title,
	truncated,
	labels,
	children,
}: {
	title: string
	truncated?: boolean
	labels: TraceLabels
	children: ReactNode
}) {
	return (
		<details className="rk-trace__section">
			<summary>
				<span>{title}</span>
				{truncated && (
					<span className="rk-trace__chip" data-tone="warn">
						{labels.truncated}
					</span>
				)}
			</summary>
			{children}
		</details>
	)
}

function describeMessage(message: AgentMessage): string {
	switch (message.role) {
		case 'system':
			return message.content
		case 'user':
			return typeof message.content === 'string' ? message.content : JSON.stringify(message.content)
		case 'assistant':
			return (
				message.content ??
				(message.toolCalls?.map((call) => call.name).join(', ') || '(tool calls)')
			)
		case 'tool':
			return message.content
	}
}

function formatArguments(args: unknown): string {
	if (args === undefined) return ''
	try {
		return JSON.stringify(args, null, 2) ?? ''
	} catch {
		return '[unserializable]'
	}
}

function formatMs(ms: number): string {
	return ms < 1000 ? `${Math.round(ms)} ms` : `${(ms / 1000).toFixed(1)} s`
}

function formatDuration(startedAt: number, endedAt?: number): string {
	return formatMs(Math.max(0, (endedAt ?? Date.now()) - startedAt))
}

function cx(...values: (string | false | null | undefined)[]): string {
	return values.filter(Boolean).join(' ')
}
