import type { AgentEnvironment } from '@rikka-agentjs/agent'
import type { ChatItem, ChatSession, ChatWorkspaceStore } from '@rikka-agentjs/chat-core'
import { type ReactNode, useEffect, useMemo, useRef, useState } from 'react'

import { ChatComposer } from './ChatComposer'
import { ChatContextMeter } from './ChatContextMeter'
import { ChatEnvironmentPanel } from './ChatEnvironmentPanel'
import { ChatMessageList } from './ChatMessageList'
import {
	type ChatPanelPage,
	ChatSessionRail,
	RailButton,
	isEmptyChatSession,
} from './ChatSessionRail'
import { ChatSettingsPanel } from './ChatSettingsPanel'
import { ChatLabelsProvider, cx } from './context'
import { ChatIcon } from './icons'
import { type ChatLabels, type ChatLocale, builtinLabels, describeNotice } from './labels'
import { ModelCatalogStore } from './modelCatalog'
import { useChatEnvironment } from './useChatEnvironment'
import { useChatSession } from './useChatSession'
import type { ChatSettingsTarget } from './useChatSettings'
import { useChatWorkspace } from './useChatWorkspace'

export interface ChatPanelBaseProps {
	/** 内置文案语言，默认中文 */
	locale?: ChatLocale
	/** 逐项覆盖内置文案 */
	labels?: Partial<ChatLabels>
	/** 自定义头部；传 null 隐藏 */
	header?: ReactNode
	/** 空态；传 null 隐藏 */
	empty?: ReactNode
	/** 只在 `.rk-chat` 上强制主题，默认浅色 */
	theme?: 'light' | 'dark'
	/** 是否提供设置入口，默认 true */
	showSettings?: boolean
	/** 是否显示上下文占用，默认 true */
	showContext?: boolean
	/** 是否显示输入区的模型与思考选择，默认 true */
	showModel?: boolean
	/** 是否提供环境入口，默认 true */
	showEnvironment?: boolean
	/** 是否提供清空对话入口，默认 true */
	showClear?: boolean
	/** 模型目录存储；不传时用 localStorage */
	modelCatalog?: ModelCatalogStore
	/** 拉取模型列表用的 fetch；不传时用全局 fetch */
	fetchImpl?: typeof fetch
	className?: string
}

export type ChatPanelProps = ChatPanelBaseProps &
	({ session: ChatSession } | { workspace: ChatWorkspaceStore })

interface ChatPanelViewProps {
	labels: ChatLabels
	header?: ReactNode
	empty?: ReactNode
	theme?: 'light' | 'dark'
	showSettings: boolean
	showContext: boolean
	showModel: boolean
	showEnvironment: boolean
	showClear: boolean
	modelCatalog: ModelCatalogStore
	fetchImpl?: typeof fetch
	className?: string
}

/** 完整聊天面板：左侧图标轨、头部、消息流、提示条、输入区与设置 */
export function ChatPanel(props: ChatPanelProps) {
	const {
		locale = 'zh',
		labels: overrides,
		header,
		empty,
		theme,
		showSettings = true,
		showContext = true,
		showModel = true,
		showEnvironment = true,
		showClear = true,
		modelCatalog,
		fetchImpl,
		className,
	} = props
	const merged = useMemo(() => ({ ...builtinLabels(locale), ...overrides }), [locale, overrides])
	const [fallbackCatalog] = useState(() => new ModelCatalogStore())
	const catalogStore = modelCatalog ?? fallbackCatalog
	const view: ChatPanelViewProps = {
		labels: merged,
		header,
		empty,
		theme,
		showSettings,
		showContext,
		showModel,
		showEnvironment,
		showClear,
		modelCatalog: catalogStore,
		fetchImpl,
		className,
	}

	return (
		<ChatLabelsProvider labels={merged}>
			{isWorkspaceProps(props) ? (
				<ChatWorkspacePanel workspace={props.workspace} {...view} />
			) : (
				<ChatSessionPanel session={props.session} {...view} />
			)}
		</ChatLabelsProvider>
	)
}

function isWorkspaceProps(
	props: ChatPanelProps
): props is ChatPanelBaseProps & { workspace: ChatWorkspaceStore } {
	return 'workspace' in props
}

function ChatSessionPanel({ session, ...view }: ChatPanelViewProps & { session: ChatSession }) {
	const snapshot = useChatSession(session)
	const [panel, setPanel] = useState<ChatPanelPage>(null)
	const togglePanel = (next: Exclude<ChatPanelPage, null>) =>
		setPanel((current) => (current === next ? null : next))

	return (
		<ChatPanelSurface
			session={session}
			settings={session}
			environment={snapshot.environment}
			panel={panel}
			onClosePanel={() => setPanel(null)}
			rail={
				<nav className="rk-chat__rail" aria-label={view.labels.title}>
					<RailButton
						label={view.labels.title}
						icon="chat"
						active={panel === null}
						onClick={() => setPanel(null)}
					/>
					<span className="rk-chat__rail-spacer" />

					{view.showSettings && (
						<RailButton
							label={view.labels.settings}
							icon="settings"
							active={panel === 'settings'}
							disabled={snapshot.busy}
							onClick={() => togglePanel('settings')}
						/>
					)}
					{view.showEnvironment && (
						<RailButton
							label={view.labels.environment}
							icon="environment"
							active={panel === 'environment'}
							onClick={() => togglePanel('environment')}
						/>
					)}
				</nav>
			}
			view={view}
		/>
	)
}

function ChatWorkspacePanel({
	workspace,
	...view
}: ChatPanelViewProps & { workspace: ChatWorkspaceStore }) {
	const snapshot = useChatWorkspace(workspace)
	const environment = useChatEnvironment(workspace.environment)
	const [panel, setPanel] = useState<ChatPanelPage>(null)
	const activeId = snapshot.activeId
	const activeSession = activeId ? workspace.session(activeId) : null
	// 共享同一编辑器的会话不能并行：其他会话运行时只允许编辑草稿
	const otherBusy = snapshot.entries.some((entry) => entry.busy && entry.id !== activeId)

	useEffect(() => {
		if (workspace.snapshot.activeId !== null) return
		try {
			workspace.create()
		} catch {
			// 宿主工厂失败时保留空轨道，由宿主处理错误
		}
	}, [workspace])

	const pruneEmptySessions = () => {
		const entries = workspace.snapshot.entries
		if (entries.length <= 1) return

		for (const entry of entries) {
			if (workspace.snapshot.entries.length <= 1) break
			if (entry.id === workspace.activeId) continue
			const session = workspace.session(entry.id)
			if (session && isEmptyChatSession(session)) workspace.close(entry.id)
		}

		const current = workspace.activeSession
		if (current && isEmptyChatSession(current) && workspace.snapshot.entries.length > 1) {
			workspace.close(workspace.activeId!)
		}
	}

	const selectSession = (id: string) => {
		const previousId = workspace.activeId
		if (id === previousId) {
			setPanel(null)
			return
		}
		workspace.select(id)
		const previous = previousId ? workspace.session(previousId) : null
		if (
			previousId &&
			previous &&
			isEmptyChatSession(previous) &&
			workspace.snapshot.entries.length > 1
		) {
			workspace.close(previousId)
		}
		setPanel(null)
	}

	const createSession = () => {
		const previousId = workspace.activeId
		const previous = previousId ? workspace.session(previousId) : null
		const previousEmpty = previous ? isEmptyChatSession(previous) : false
		try {
			workspace.create()
		} catch {
			return
		}
		if (previousId && previousEmpty && workspace.snapshot.entries.length > 1) {
			workspace.close(previousId)
		}
		setPanel(null)
	}

	const openPanel = (next: Exclude<ChatPanelPage, null>) => {
		if (panel === next) {
			setPanel(null)
			return
		}
		pruneEmptySessions()
		setPanel(next)
	}

	const rail = (
		<ChatSessionRail
			workspace={workspace}
			entries={snapshot.entries}
			activeId={activeId}
			panel={panel}
			labels={view.labels}
			showSettings={view.showSettings}
			showEnvironment={view.showEnvironment}
			onSelect={selectSession}
			onCreate={createSession}
			onOpenPanel={openPanel}
		/>
	)

	if (!activeSession) {
		return (
			<section
				className={cx('rk-chat', view.className)}
				data-rk-theme={view.theme}
				data-status="idle"
			>
				{rail}
				<div className="rk-chat__main">
					{panel === 'settings' && view.showSettings && (
						<ChatSettingsPanel
							target={workspace.settings}
							modelCatalog={view.modelCatalog}
							fetchImpl={view.fetchImpl}
							onClose={() => setPanel(null)}
						/>
					)}
				</div>
			</section>
		)
	}

	return (
		<ChatPanelSurface
			session={activeSession}
			settings={workspace.settings}
			environment={environment ?? activeSession.snapshot.environment}
			panel={panel}
			onClosePanel={() => setPanel(null)}
			chatKey={activeId ?? undefined}
			rail={rail}
			view={view}
			disabled={otherBusy}
		/>
	)
}

interface ChatPanelSurfaceProps {
	session: ChatSession
	settings: ChatSettingsTarget
	environment: AgentEnvironment
	panel: ChatPanelPage
	onClosePanel: () => void
	rail: ReactNode
	chatKey?: string
	view: ChatPanelViewProps
	/** 其他会话正在运行：只禁用发起新一轮，草稿与浏览照常 */
	disabled?: boolean
}

function ChatPanelSurface({
	session,
	settings,
	environment,
	panel,
	onClosePanel,
	rail,
	chatKey,
	view,
	disabled = false,
}: ChatPanelSurfaceProps) {
	const snapshot = useChatSession(session)
	const settingsOpen = panel === 'settings' && view.showSettings
	const environmentOpen = panel === 'environment' && view.showEnvironment
	const chatOpen = !settingsOpen && !environmentOpen

	return (
		<section
			className={cx('rk-chat', view.className)}
			data-status={snapshot.busy ? 'busy' : 'idle'}
			data-rk-theme={view.theme}
		>
			{rail}

			<div className="rk-chat__main">
				{view.header !== null &&
					(view.header ?? (
						<header className="rk-chat__head">
							<span className="rk-chat__title">{view.labels.title}</span>
							<span className="rk-chat__head-spacer" />
							{view.showClear && chatOpen && (
								<button
									type="button"
									className="rk-chat__head-action"
									title={view.labels.clear}
									disabled={!snapshot.canClear}
									onClick={() => session.reset()}
								>
									<ChatIcon name="clear" size={16} />
									<span className="rk-chat__sr-only">{view.labels.clear}</span>
								</button>
							)}
						</header>
					))}

				{snapshot.notice && (
					<div className="rk-chat__notice" role="status">
						<span>{describeNotice(snapshot.notice, view.labels)}</span>
						<button
							type="button"
							className="rk-chat__action"
							onClick={() => session.dismissNotice()}
						>
							{view.labels.dismiss}
						</button>
					</div>
				)}

				<ChatView
					key={chatKey}
					open={chatOpen}
					session={session}
					settingsTarget={settings}
					empty={view.empty}
					showContext={view.showContext}
					showModel={view.showModel}
					labels={view.labels}
					modelCatalog={view.modelCatalog}
					disabled={disabled}
				/>

				{settingsOpen && (
					<ChatSettingsPanel
						target={settings}
						modelCatalog={view.modelCatalog}
						fetchImpl={view.fetchImpl}
						onClose={onClosePanel}
					/>
				)}

				{environmentOpen && (
					<ChatEnvironmentPanel environment={environment} onClose={onClosePanel} />
				)}
			</div>
		</section>
	)
}

interface ChatViewProps {
	session: ChatSession
	/** 模型与思考档位的应用目标 */
	settingsTarget: ChatSettingsTarget
	/** 面板打开时对话内容不渲染，关闭后重挂以重新贴底 */
	open: boolean
	empty?: ReactNode
	showContext: boolean
	showModel: boolean
	labels: ChatLabels
	modelCatalog: ModelCatalogStore
	disabled?: boolean
}

function ChatView({
	session,
	settingsTarget,
	open,
	empty,
	showContext,
	showModel,
	labels,
	modelCatalog,
	disabled = false,
}: ChatViewProps) {
	const snapshot = useChatSession(session)
	const [editing, setEditing] = useState<string | null>(null)
	const editingRef = useRef<string | null>(null)

	useEffect(() => {
		editingRef.current = editing
	}, [editing])

	// 离开编辑中的会话时清掉还原出的草稿，避免切回来当普通消息发送
	useEffect(
		() => () => {
			if (editingRef.current !== null) session.clearDraft()
		},
		[session]
	)

	useEffect(() => {
		if (snapshot.items.length === 0) setEditing(null)
	}, [snapshot.items.length])

	const startEdit = (item: Extract<ChatItem, { kind: 'user' }>) => {
		if (!session.restoreDraft(item.id)) return
		setEditing(item.id)
		session.dismissNotice()
	}

	const cancelEdit = () => {
		setEditing(null)
		session.clearDraft()
	}

	const submit = async () => {
		if (disabled) return
		if (!editing) {
			await session.submit()
			return
		}
		await session.editAndResend(editing, session.snapshot.draft.text)
		setEditing(null)
	}

	if (!open) return null

	return (
		<>
			<ChatMessageList session={session} onEdit={startEdit} empty={empty} />

			{snapshot.error && (
				<div className="rk-chat__error" role="alert">
					<span>{snapshot.error.message}</span>
					{snapshot.error.retryable && (
						<button
							type="button"
							className="rk-chat__action"
							disabled={snapshot.busy || disabled}
							onClick={() => void session.regenerate()}
						>
							{labels.retry}
						</button>
					)}
				</div>
			)}

			<div className="rk-chat__foot">
				<ChatComposer
					session={session}
					settingsTarget={settingsTarget}
					editing={editing !== null}
					onSubmit={submit}
					onCancelEdit={cancelEdit}
					showModel={showModel}
					modelCatalog={modelCatalog}
					disabled={disabled}
				/>
				{showContext && (
					<div className="rk-chat__meta">
						<ChatContextMeter session={session} />
					</div>
				)}
			</div>
		</>
	)
}
