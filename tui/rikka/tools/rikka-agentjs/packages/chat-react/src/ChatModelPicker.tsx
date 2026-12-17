import { type ChatSession, normalizeBaseURL } from '@rikka-agentjs/chat-core'
import { useEffect, useRef, useState } from 'react'

import { cx, useChatLabels } from './context'
import { formatContextWindow, hostOf } from './format'
import { ChatIcon } from './icons'
import { reasoningLabel } from './labels'
import {
	type CatalogModel,
	type CatalogProvider,
	type ModelCatalog,
	ModelCatalogStore,
	catalogReasoningOptions,
	catalogSelection,
	emptyCatalog,
	settingsForCatalog,
} from './modelCatalog'
import { useChatSession } from './useChatSession'
import type { ChatSettingsTarget } from './useChatSettings'

export interface ChatModelPickerProps {
	session: ChatSession
	/** 应用设置的目标；会话组模式下传 workspace.settings */
	target?: ChatSettingsTarget
	/** 模型目录存储；不传时用 localStorage */
	modelCatalog?: ModelCatalogStore
	className?: string
}

interface ModelRow {
	provider: CatalogProvider
	model: CatalogModel
}

type PickerView = 'none' | 'model' | 'reasoning'

/**
 * 模型选择：输入区内发送按钮左侧的入口
 *
 * 模型列表来自目录；目录为空时不展示模型
 * 思考档位是模型列表底部的二级页
 */
export function ChatModelPicker({
	session,
	target = session,
	modelCatalog,
	className,
}: ChatModelPickerProps) {
	const snapshot = useChatSession(session)
	const labels = useChatLabels()
	const [fallbackStore] = useState(() => new ModelCatalogStore())
	const store = modelCatalog ?? fallbackStore
	const [view, setView] = useState<PickerView>('none')
	const root = useRef<HTMLDivElement>(null)

	const catalog = store.get() ?? emptyCatalog()
	const selection = catalogSelection(catalog, snapshot.settings)
	const catalogModel = selection?.model ?? null
	const optionBase = catalogModel
		? catalogReasoningOptions(catalogModel, snapshot.reasoningOptions)
		: snapshot.reasoningOptions
	const currentReasoning = snapshot.model?.reasoning ?? ''
	const reasoningOptions = optionBase.some((option) => option.value === currentReasoning)
		? optionBase
		: [...optionBase, { value: currentReasoning }]
	const currentReasoningLabel = reasoningLabel(labels, {
		value: currentReasoning,
		...(reasoningOptions.find((option) => option.value === currentReasoning) ?? {}),
	})
	const showReasoning = catalogModel ? catalogModel.reasoningLevels.length > 0 : true
	const rows = modelRows(catalog)
	const displayModel = snapshot.model?.model || snapshot.settings.model || labels.model

	useEffect(() => {
		if (view === 'none') return
		const onPointerDown = (event: PointerEvent) => {
			if (!root.current?.contains(event.target as Node)) setView('none')
		}
		const onKeyDown = (event: KeyboardEvent) => {
			if (event.key === 'Escape') setView('none')
		}
		document.addEventListener('pointerdown', onPointerDown)
		document.addEventListener('keydown', onKeyDown)
		return () => {
			document.removeEventListener('pointerdown', onPointerDown)
			document.removeEventListener('keydown', onKeyDown)
		}
	}, [view])

	const choose = (row: ModelRow) => {
		if (target.snapshot.busy) return
		const next = settingsForCatalog(catalog, row.provider.id, row.model.id, snapshot.settings)
		if (!next) return
		const storedKey = row.provider.apiKey.trim()
		const sameEndpoint =
			normalizeBaseURL(row.provider.baseURL) === normalizeBaseURL(snapshot.settings.baseURL)
		const apiKey = storedKey ? storedKey : sameEndpoint ? undefined : null
		if (!target.applySettings({ ...next, apiKey })) return
		store.save({
			...catalog,
			activeProviderId: row.provider.id,
			activeModelId: row.model.id,
		})
		setView('none')
	}

	const chooseReasoning = (value: string) => {
		if (target.snapshot.busy) return
		target.applySettings({ reasoning: value })
		setView('none')
	}

	return (
		<div className={cx('rk-chat__model', className)} ref={root} data-open={view}>
			<button
				type="button"
				className="rk-chat__model-button"
				disabled={target.snapshot.busy}
				aria-haspopup="menu"
				aria-expanded={view !== 'none'}
				onClick={() => setView(view === 'none' ? 'model' : 'none')}
			>
				<span className="rk-chat__model-icon">
					<ChatIcon name="model" size={14} />
				</span>
				<span className="rk-chat__model-name">{displayModel}</span>
				<span className="rk-chat__model-chevron">
					<ChatIcon name="chevron" size={12} />
				</span>
			</button>

			{view !== 'none' && (
				<div
					className="rk-chat__model-pop"
					role="listbox"
					aria-label={view === 'model' ? labels.model : labels.reasoningLevel}
				>
					{view === 'model' ? (
						<>
							<div className="rk-chat__model-pop-head">
								<span>{labels.model}</span>
								<span>{rows.length}</span>
							</div>
							{rows.length === 0 ? (
								<p className="rk-chat__model-empty">{labels.modelEmpty}</p>
							) : (
								rows.map((row) => {
									const active =
										selection?.provider.id === row.provider.id &&
										selection.model.id === row.model.id
									return (
										<button
											type="button"
											role="option"
											aria-selected={active}
											className="rk-chat__model-row"
											key={`${row.provider.id}:${row.model.id}`}
											onClick={() => choose(row)}
										>
											<span
												className="rk-chat__model-dot"
												data-active={active ? 'true' : undefined}
											/>
											<span className="rk-chat__model-row-body">
												<span className="rk-chat__model-row-name">{row.model.model || '—'}</span>
												<span className="rk-chat__model-row-meta">
													{[
														row.provider.name || hostOf(row.provider.baseURL) || labels.provider,
														formatContextWindow(row.model.contextWindow),
													]
														.filter(Boolean)
														.join(' · ')}
												</span>
											</span>
										</button>
									)
								})
							)}

							{showReasoning && (
								<>
									<span className="rk-chat__pop-div" />
									<button
										type="button"
										className="rk-chat__model-row rk-chat__pop-link"
										onClick={() => setView('reasoning')}
									>
										<span className="rk-chat__model-dot" />
										<span className="rk-chat__model-row-body">
											<span className="rk-chat__model-row-name">{labels.reasoningLevel}</span>
											<span className="rk-chat__model-row-meta">{currentReasoningLabel}</span>
										</span>
										<span className="rk-chat__pop-chevron">
											<ChatIcon name="chevron" size={12} />
										</span>
									</button>
								</>
							)}
						</>
					) : (
						<>
							<div className="rk-chat__model-pop-head">
								<button
									type="button"
									className="rk-chat__pop-back"
									onClick={() => setView('model')}
								>
									<ChatIcon name="back" size={12} />
									{labels.back}
								</button>
								<span>{labels.reasoningLevel}</span>
							</div>
							{reasoningOptions.map((option) => {
								const active = option.value === currentReasoning
								return (
									<button
										type="button"
										role="option"
										aria-selected={active}
										className="rk-chat__model-row"
										key={option.value || 'default'}
										disabled={target.snapshot.busy}
										onClick={() => chooseReasoning(option.value)}
									>
										<span
											className="rk-chat__model-dot"
											data-active={active ? 'true' : undefined}
										/>
										<span className="rk-chat__model-row-body">
											<span className="rk-chat__model-row-name">
												{reasoningLabel(labels, option)}
											</span>
										</span>
									</button>
								)
							})}
						</>
					)}
				</div>
			)}
		</div>
	)
}

function modelRows(catalog: ModelCatalog): ModelRow[] {
	return catalog.providers.flatMap((provider) =>
		provider.models.map((model) => ({ provider, model }))
	)
}
