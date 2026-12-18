import type { AgentEnvironment, AgentToolInfo } from '@rikka-agentjs/agent'
import type { ReactNode } from 'react'

import { cx, useChatLabels } from './context'
import type { ChatLabels } from './labels'

export interface ChatEnvironmentPanelProps {
	environment: AgentEnvironment
	onClose: () => void
	className?: string
}

/** 只读运行环境页：工具、code 运行时、插件、提示词与运行参数 */
export function ChatEnvironmentPanel({
	environment,
	onClose,
	className,
}: ChatEnvironmentPanelProps) {
	const labels = useChatLabels()
	const modelFacing = environment.tools.filter((tool) => tool.modelFacing)
	const codeCallable = environment.tools.filter((tool) => tool.codeCallable)

	return (
		<section className={cx('rk-chat__env', className)}>
			<header className="rk-chat__env-head">
				<span className="rk-chat__env-title">{labels.environmentTitle}</span>
				<button type="button" className="rk-chat__action" onClick={onClose}>
					{labels.back}
				</button>
			</header>

			<div className="rk-chat__env-body">
				<Section title={`${labels.environmentTools} · ${environment.tools.length}`}>
					{environment.tools.length === 0 ? (
						<p className="rk-chat__env-empty">{labels.environmentToolsEmpty}</p>
					) : (
						<>
							<ToolGroup
								title={`${labels.environmentModelFacing} · ${modelFacing.length}`}
								tools={modelFacing}
								labels={labels}
							/>
							{environment.code && (
								<ToolGroup
									title={`${labels.environmentCodeCallable} · ${codeCallable.length}`}
									tools={codeCallable}
									labels={labels}
									empty={labels.environmentCodeCallableEmpty}
								/>
							)}
						</>
					)}
				</Section>

				{environment.code && (
					<Section title={labels.environmentCode}>
						<Rows>
							<Row label={labels.environmentCodeLanguage} value={environment.code.language} />
							<Row label={labels.environmentCodeIsolation} value={environment.code.isolation} />
							<Row
								label={labels.environmentCodeRetainsState}
								value={environment.code.retainsState ? labels.environmentYes : labels.environmentNo}
							/>
							<Row
								label={labels.environmentCodeBindings}
								value={environment.code.bindings.length}
							/>
							<Row
								label={labels.environmentCodeNamespaces}
								value={environment.code.namespaces.join(', ')}
							/>
						</Rows>

						<div className="rk-chat__env-group">
							<span className="rk-chat__env-group-title">{labels.environmentCodeConstraints}</span>
							{environment.code.constraints ? (
								<Rows>
									<Row
										label={labels.environmentCodeTimeout}
										value={formatDuration(environment.code.constraints.timeoutMs)}
									/>
									<Row
										label={labels.environmentCodeProgramBytes}
										value={formatBytes(environment.code.constraints.maxProgramBytes)}
									/>
									<Row
										label={labels.environmentCodeToolCalls}
										value={environment.code.constraints.limits?.maxToolCalls ?? '—'}
									/>
									<Row
										label={labels.environmentCodeOutputBytes}
										value={formatBytes(environment.code.constraints.limits?.maxOutputBytes)}
									/>
									<Row
										label={labels.environmentCodeValueBytes}
										value={formatBytes(environment.code.constraints.limits?.maxValueBytes)}
									/>
								</Rows>
							) : (
								<p className="rk-chat__env-empty">{labels.environmentCodeUndeclared}</p>
							)}
						</div>

						<div className="rk-chat__env-group">
							<span className="rk-chat__env-group-title">{labels.environmentCodeApi}</span>
							<div className="rk-chat__env-api">
								<code>tools.&lt;name&gt;(args)</code>
								<code>inspect(...)</code>
								<code>ToolCallError</code>
							</div>
						</div>
					</Section>
				)}

				<Section title={labels.environmentRuntime}>
					<Rows>
						<Row
							label={labels.environmentPresentation}
							value={
								environment.presentation === 'code'
									? labels.environmentPresentationCode
									: labels.environmentPresentationNative
							}
						/>
						<Row label={labels.environmentMaxSteps} value={environment.runtime.maxStepsPerTurn} />
						<Row
							label={labels.streaming}
							value={environment.runtime.stream ? labels.environmentYes : labels.environmentNo}
						/>
						<Row
							label={labels.environmentCompressionThreshold}
							value={`${Math.round(environment.runtime.compression.threshold * 100)}%`}
						/>
						<Row
							label={labels.environmentCompressionKeep}
							value={environment.runtime.compression.keepRecentTurns}
						/>
					</Rows>
				</Section>

				{environment.plugins.length > 0 && (
					<Section title={labels.environmentPlugins}>
						{environment.plugins.map((plugin) => (
							<div className="rk-chat__env-plugin" key={plugin.name}>
								<span className="rk-chat__env-plugin-name">{plugin.name}</span>
								<span className="rk-chat__env-tool-tags">
									{plugin.systemPrompt && (
										<span className="rk-chat__tag">{labels.environmentPluginPrompt}</span>
									)}
									{plugin.tools.length > 0 && (
										<span className="rk-chat__tag">
											{labels.environmentPluginTools} {plugin.tools.length}
										</span>
									)}
									{plugin.context && (
										<span className="rk-chat__tag">{labels.environmentPluginContext}</span>
									)}
								</span>
							</div>
						))}
					</Section>
				)}

				{environment.contexts.length > 0 && (
					<Section title={labels.environmentContexts}>
						<div className="rk-chat__env-chips">
							{environment.contexts.map((label, index) => (
								<span key={`${label}-${index}`} className="rk-chat__tag">
									{label}
								</span>
							))}
						</div>
					</Section>
				)}

				<Section
					title={labels.environmentPrompt}
					hint={environment.prompt ? labels.environmentPromptHint : undefined}
				>
					{environment.prompt ? (
						environment.prompt.segments.map((segment, index) => (
							<details
								className="rk-chat__env-prompt"
								key={`${segment.source}-${segment.label}-${index}`}
							>
								<summary className="rk-chat__env-prompt-head">
									<span className="rk-chat__env-prompt-source">{segment.source}</span>
									<span className="rk-chat__env-prompt-label">{segment.label}</span>
									<span className="rk-chat__env-prompt-size">
										{segment.text.length} {labels.environmentPromptChars}
									</span>
								</summary>
								<pre className="rk-chat__env-prompt-body">{segment.text}</pre>
							</details>
						))
					) : (
						<p className="rk-chat__env-empty">{labels.environmentPromptEmpty}</p>
					)}
				</Section>
			</div>
		</section>
	)
}

function Section({ title, hint, children }: { title: string; hint?: string; children: ReactNode }) {
	return (
		<section className="rk-chat__env-section">
			<header className="rk-chat__env-section-head">
				<span className="rk-chat__env-section-title">{title}</span>
				{hint && <span className="rk-chat__env-section-hint">{hint}</span>}
			</header>
			{children}
		</section>
	)
}

function Rows({ children }: { children: ReactNode }) {
	return <div className="rk-chat__env-rows">{children}</div>
}

function Row({ label, value }: { label: string; value: ReactNode }) {
	return (
		<div className="rk-chat__env-row">
			<span className="rk-chat__env-label">{label}</span>
			<span className="rk-chat__env-value">{value}</span>
		</div>
	)
}

function ToolGroup({
	title,
	tools,
	labels,
	empty,
}: {
	title: string
	tools: readonly AgentToolInfo[]
	labels: ChatLabels
	empty?: string
}) {
	return (
		<div className="rk-chat__env-group">
			<span className="rk-chat__env-group-title">{title}</span>
			{tools.length === 0 ? (
				<p className="rk-chat__env-empty">{empty ?? labels.environmentToolsEmpty}</p>
			) : (
				tools.map((tool) => (
					<div className="rk-chat__env-tool" key={tool.name}>
						<div className="rk-chat__env-tool-head">
							<span className="rk-chat__env-tool-name">{tool.name}</span>
							<span className="rk-chat__env-tool-tags">
								{tool.readOnly && (
									<span className="rk-chat__tag">{labels.environmentToolReadOnly}</span>
								)}
								{tool.destructive && (
									<span className="rk-chat__tag" data-state="warn">
										{labels.environmentToolDestructive}
									</span>
								)}
								{tool.approval && (
									<span className="rk-chat__tag" data-state="live">
										{labels.environmentToolApproval}
									</span>
								)}
							</span>
						</div>
						{tool.description && (
							<span className="rk-chat__env-tool-desc" title={tool.description}>
								{tool.description}
							</span>
						)}
					</div>
				))
			)}
		</div>
	)
}

function formatDuration(value: number | undefined): string {
	if (value === undefined) return '—'
	if (value < 1_000) return `${value} ms`
	return `${Math.round(value / 1_000)} s`
}

function formatBytes(value: number | undefined): string {
	if (value === undefined) return '—'
	if (value < 1_024) return `${value} B`
	if (value < 1_024 * 1_024) return `${Math.round(value / 1_024)} KB`
	return `${Math.round((value / (1_024 * 1_024)) * 10) / 10} MB`
}
