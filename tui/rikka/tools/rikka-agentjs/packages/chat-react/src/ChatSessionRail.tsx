/**
 * 工作区左轨：会话按钮纵排、未读圆点、新建与会话右键菜单
 * 会话自上而下由旧到新，最近活跃的排在最下、紧贴 `+`，新建会话从下方追加
 */
import type {
	ChatSession,
	ChatWorkspaceEntryView,
	ChatWorkspaceStore,
} from '@rikka-agentjs/chat-core'
import { type MouseEvent, useEffect, useLayoutEffect, useRef, useState } from 'react'

import { ChatIcon, type ChatIconName } from './icons'
import type { ChatLabels } from './labels'

const MENU_WIDTH = 140
const MENU_HEIGHT = 40
const MENU_MARGIN = 8

export type ChatPanelPage = 'settings' | 'environment' | null

export interface ChatSessionRailProps {
	workspace: ChatWorkspaceStore
	entries: readonly ChatWorkspaceEntryView[]
	activeId: string | null
	panel: ChatPanelPage
	labels: ChatLabels
	showSettings: boolean
	showEnvironment: boolean
	onSelect: (id: string) => void
	onCreate: () => void
	onOpenPanel: (panel: Exclude<ChatPanelPage, null>) => void
}

interface MenuState {
	id: string
	left: number
	top: number
}

/** 无消息、无草稿、无附件且不在忙 */
export function isEmptyChatSession(session: ChatSession): boolean {
	const snapshot = session.snapshot
	return (
		snapshot.items.length === 0 &&
		snapshot.draft.text.trim() === '' &&
		snapshot.draft.attachments.length === 0 &&
		!snapshot.busy
	)
}

export function ChatSessionRail({
	workspace,
	entries,
	activeId,
	panel,
	labels,
	showSettings,
	showEnvironment,
	onSelect,
	onCreate,
	onOpenPanel,
}: ChatSessionRailProps) {
	const [menu, setMenu] = useState<MenuState | null>(null)
	const menuRef = useRef<HTMLDivElement>(null)
	const listRef = useRef<HTMLDivElement>(null)
	const busy = entries.some((entry) => entry.busy)

	const target = menu ? (entries.find((entry) => entry.id === menu.id) ?? null) : null
	const targetSession = menu ? workspace.session(menu.id) : null
	const last = entries.length <= 1
	const empty = targetSession ? isEmptyChatSession(targetSession) : true
	const running = targetSession?.snapshot.busy ?? false
	const deleteDisabled = last || empty || running
	const deleteLabel = last
		? labels.deleteSessionLast
		: empty
			? labels.deleteSessionEmpty
			: running
				? labels.deleteSessionRunning
				: labels.deleteSession

	useEffect(() => {
		if (menu && !entries.some((entry) => entry.id === menu.id)) setMenu(null)
	}, [entries, menu])

	useEffect(() => {
		if (!menu) return
		const onPointerDown = (event: PointerEvent) => {
			if (!menuRef.current?.contains(event.target as Node)) setMenu(null)
		}
		const onKeyDown = (event: KeyboardEvent) => {
			if (event.key === 'Escape') setMenu(null)
		}
		const onScroll = () => setMenu(null)
		document.addEventListener('pointerdown', onPointerDown)
		document.addEventListener('keydown', onKeyDown)
		window.addEventListener('scroll', onScroll, true)
		window.addEventListener('resize', onScroll)
		window.addEventListener('blur', onScroll)
		return () => {
			document.removeEventListener('pointerdown', onPointerDown)
			document.removeEventListener('keydown', onKeyDown)
			window.removeEventListener('scroll', onScroll, true)
			window.removeEventListener('resize', onScroll)
			window.removeEventListener('blur', onScroll)
		}
	}, [menu])

	useLayoutEffect(() => {
		if (!menu) return
		const node = menuRef.current
		if (!node) return
		const rect = node.getBoundingClientRect()
		if (rect.width <= 0 || rect.height <= 0) return
		const left = Math.max(
			MENU_MARGIN,
			Math.min(menu.left, window.innerWidth - rect.width - MENU_MARGIN)
		)
		const top = Math.max(
			MENU_MARGIN,
			Math.min(menu.top, window.innerHeight - rect.height - MENU_MARGIN)
		)
		if (left !== menu.left || top !== menu.top) setMenu({ ...menu, left, top })
	}, [menu])

	// 会话数变化后贴住最新一端，新建的会话不会落在可视区外
	useLayoutEffect(() => {
		const node = listRef.current
		if (node) node.scrollTop = node.scrollHeight
	}, [entries.length])

	const openMenu = (event: MouseEvent<HTMLButtonElement>, id: string) => {
		event.preventDefault()
		const maxLeft = Math.max(MENU_MARGIN, window.innerWidth - MENU_WIDTH - MENU_MARGIN)
		const maxTop = Math.max(MENU_MARGIN, window.innerHeight - MENU_HEIGHT - MENU_MARGIN)
		const left = Math.max(MENU_MARGIN, Math.min(event.clientX, maxLeft))
		const top = Math.max(MENU_MARGIN, Math.min(event.clientY, maxTop))
		setMenu({ id, left, top })
	}

	const remove = () => {
		if (!menu || deleteDisabled) return
		workspace.close(menu.id)
		setMenu(null)
	}

	return (
		<nav className="rk-chat__rail" aria-label={labels.sessions}>
			<div ref={listRef} className="rk-chat__rail-list">
				{entries.toReversed().map((entry) => (
					<RailButton
						key={entry.id}
						label={entry.unread ? `${entry.title} · ${labels.unread}` : entry.title}
						icon="chat"
						unread={entry.unread}
						sessionId={entry.id}
						active={panel === null && entry.id === activeId}
						onClick={() => onSelect(entry.id)}
						onContextMenu={(event) => openMenu(event, entry.id)}
					/>
				))}
			</div>
			<RailButton label={labels.newSession} icon="plus" onClick={onCreate} />
			<span className="rk-chat__rail-spacer" />

			{showSettings && (
				<RailButton
					label={labels.settings}
					icon="settings"
					active={panel === 'settings'}
					disabled={busy}
					onClick={() => onOpenPanel('settings')}
				/>
			)}
			{showEnvironment && (
				<RailButton
					label={labels.environment}
					icon="environment"
					active={panel === 'environment'}
					disabled={activeId === null}
					onClick={() => onOpenPanel('environment')}
				/>
			)}

			{menu && target && (
				<div
					ref={menuRef}
					className="rk-chat__session-menu"
					role="menu"
					style={{ left: menu.left, top: menu.top }}
				>
					<button
						type="button"
						role="menuitem"
						className="rk-chat__session-menu-item"
						disabled={deleteDisabled}
						onClick={remove}
					>
						{deleteLabel}
					</button>
				</div>
			)}
		</nav>
	)
}

export function RailButton({
	label,
	icon,
	active,
	disabled,
	unread = false,
	sessionId,
	onClick,
	onContextMenu,
}: {
	label: string
	icon: ChatIconName
	active?: boolean
	disabled?: boolean
	/** 未读标记：按钮右上角显示圆点 */
	unread?: boolean
	sessionId?: string
	onClick: () => void
	onContextMenu?: (event: MouseEvent<HTMLButtonElement>) => void
}) {
	return (
		<button
			type="button"
			className="rk-chat__rail-button"
			aria-label={label}
			aria-pressed={active}
			title={label}
			disabled={disabled}
			data-session-id={sessionId}
			data-unread={unread ? 'true' : undefined}
			onClick={onClick}
			onContextMenu={onContextMenu}
		>
			<ChatIcon name={icon} size={18} />
			{unread && <span className="rk-chat__rail-unread" aria-hidden="true" />}
			<span className="rk-chat__sr-only">{label}</span>
		</button>
	)
}
