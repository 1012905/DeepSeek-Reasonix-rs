import {
	type ChatSettings,
	type ChatSettingsView,
	type SettingsIssueCode,
	normalizeBaseURL,
} from '@rikka-agentjs/chat-core'
import { type ReactNode, useState } from 'react'

import { cx, useChatLabels } from './context'
import { formatContextWindow, hostOf } from './format'
import { ChatIcon } from './icons'
import type { ChatLabels } from './labels'
import {
	type CatalogModel,
	type CatalogProvider,
	type ModelCatalog,
	ModelCatalogStore,
	createCatalogModel,
	createCatalogProvider,
	emptyCatalog,
	fetchProviderModels,
	retainActiveSelection,
} from './modelCatalog'
import { type ChatSettingsTarget, useChatSettings } from './useChatSettings'

export interface ChatSettingsPanelProps {
	target: ChatSettingsTarget
	onClose: () => void
	className?: string
	/** 模型目录存储；不传时用 localStorage */
	modelCatalog?: ModelCatalogStore
	/** 拉取模型列表用的 fetch；不传时用全局 fetch */
	fetchImpl?: typeof fetch
}

/**
 * 模型设置面板
 *
 * 管理供应商与模型目录：供应商列表进详情，详情里的模型逐条折叠编辑；保存只写目录，
 * 当前会话用哪个模型仍由输入区的模型菜单决定
 */
export function ChatSettingsPanel({
	target,
	onClose,
	className,
	modelCatalog,
	fetchImpl,
}: ChatSettingsPanelProps) {
	const snapshot = useChatSettings(target)
	const labels = useChatLabels()
	const settings = snapshot.settings
	const [fallbackStore] = useState(() => new ModelCatalogStore())
	const store = modelCatalog ?? fallbackStore
	const [catalog, setCatalog] = useState<ModelCatalog>(() => store.get() ?? emptyCatalog())
	const [editing, setEditing] = useState<CatalogProvider | null>(null)

	const persist = (next: ModelCatalog) => {
		const kept = retainActiveSelection(next)
		setCatalog(kept)
		store.save(kept)
	}

	const commitProvider = (provider: CatalogProvider) => {
		persist({
			...catalog,
			providers: catalog.providers.some((entry) => entry.id === provider.id)
				? catalog.providers.map((entry) => (entry.id === provider.id ? provider : entry))
				: [...catalog.providers, provider],
		})
		setEditing(null)
	}

	const removeProvider = (providerId: string) => {
		persist({
			...catalog,
			providers: catalog.providers.filter((entry) => entry.id !== providerId),
		})
	}

	const addProvider = () => {
		setEditing(createCatalogProvider(`${labels.provider} ${catalog.providers.length + 1}`))
	}

	return (
		<div className={cx('rk-chat__settings', className)}>
			<header className="rk-chat__settings-head">
				{editing ? (
					<>
						<button type="button" className="rk-chat__pop-back" onClick={() => setEditing(null)}>
							<ChatIcon name="back" size={12} />
							{labels.back}
						</button>
						<span className="rk-chat__settings-title">{labels.editProvider}</span>
					</>
				) : (
					<span className="rk-chat__settings-title">{labels.settingsTitle}</span>
				)}
				<button type="button" className="rk-chat__action" onClick={onClose}>
					{labels.dismiss}
				</button>
			</header>

			{editing ? (
				<ProviderEditor
					key={editing.id}
					provider={editing}
					labels={labels}
					settings={settings}
					fetchImpl={fetchImpl}
					onCancel={() => setEditing(null)}
					onSave={commitProvider}
				/>
			) : (
				<ProviderList
					catalog={catalog}
					labels={labels}
					settings={settings}
					onEdit={setEditing}
					onAdd={addProvider}
					onRemove={removeProvider}
				/>
			)}
		</div>
	)
}

interface ProviderListProps {
	catalog: ModelCatalog
	labels: ChatLabels
	settings: ChatSettingsView
	onEdit: (provider: CatalogProvider) => void
	onAdd: () => void
	onRemove: (providerId: string) => void
}

function ProviderList({ catalog, labels, settings, onEdit, onAdd, onRemove }: ProviderListProps) {
	return (
		<>
			<p className="rk-chat__settings-hint">{labels.providerListHint}</p>

			{catalog.providers.length === 0 ? (
				<p className="rk-chat__settings-empty">{labels.providerEmpty}</p>
			) : (
				<ul className="rk-chat__provider-list">
					{catalog.providers.map((provider) => {
						const configured = hasAPIKey(provider, settings)
						return (
							<li className="rk-chat__provider" key={provider.id}>
								<span
									className="rk-chat__provider-dot"
									aria-hidden="true"
									data-on={configured ? 'true' : undefined}
									title={configured ? labels.apiKeyConfigured : labels.apiKeyMissing}
								/>
								<span className="rk-chat__sr-only">
									{configured ? labels.apiKeyConfigured : labels.apiKeyMissing}
								</span>
								<span className="rk-chat__provider-main">
									<span className="rk-chat__provider-name">
										{provider.name.trim() || hostOf(provider.baseURL) || labels.provider}
									</span>
									<span className="rk-chat__provider-meta">
										{provider.baseURL.trim() || labels.baseURLMissing}
									</span>
								</span>
								<span className="rk-chat__provider-actions">
									<button
										type="button"
										className="rk-chat__action"
										onClick={() => onEdit(provider)}
									>
										{labels.edit}
									</button>
									<button
										type="button"
										className="rk-chat__action"
										data-tone="danger"
										onClick={() => onRemove(provider.id)}
									>
										{labels.delete}
									</button>
								</span>
							</li>
						)
					})}
				</ul>
			)}

			<button type="button" className="rk-chat__add" onClick={onAdd}>
				<ChatIcon name="plus" size={12} />
				{labels.addProvider}
			</button>
		</>
	)
}

interface ProviderEditorProps {
	provider: CatalogProvider
	labels: ChatLabels
	settings: ChatSettingsView
	fetchImpl?: typeof fetch
	onCancel: () => void
	onSave: (provider: CatalogProvider) => void
}

function ProviderEditor({
	provider,
	labels,
	settings,
	fetchImpl,
	onCancel,
	onSave,
}: ProviderEditorProps) {
	const [draft, setDraft] = useState(provider)
	const [expandedId, setExpandedId] = useState<string | null>(null)
	const [levelDraft, setLevelDraft] = useState('')
	const [fetching, setFetching] = useState(false)
	const [fetchError, setFetchError] = useState<string | null>(null)
	const [issue, setIssue] = useState<DraftIssue | null>(null)

	const updateProvider = (patch: Partial<CatalogProvider>) => {
		setDraft((previous) => ({ ...previous, ...patch }))
		setIssue(null)
		setFetchError(null)
	}

	const updateModel = (modelId: string, patch: Partial<CatalogModel>) => {
		setDraft((previous) => ({
			...previous,
			models: previous.models.map((model) =>
				model.id === modelId ? { ...model, ...patch } : model
			),
		}))
		setIssue(null)
	}

	const toggleModel = (modelId: string) => {
		setExpandedId((current) => (current === modelId ? null : modelId))
		setLevelDraft('')
	}

	const addModel = () => {
		const next = createCatalogModel()
		setDraft((previous) => ({ ...previous, models: [...previous.models, next] }))
		setExpandedId(next.id)
		setLevelDraft('')
	}

	const removeModel = (modelId: string) => {
		setDraft((previous) => ({
			...previous,
			models: previous.models.filter((model) => model.id !== modelId),
		}))
		setExpandedId((current) => (current === modelId ? null : current))
		setIssue(null)
	}

	const pullModels = async () => {
		if (fetching) return
		if (draft.baseURL.trim() === '') {
			setFetchError(labels.fetchBaseURLRequired)
			return
		}
		setFetching(true)
		setFetchError(null)
		try {
			const fetched = await fetchProviderModels(draft, fetchImpl)
			const names = new Set(draft.models.map((model) => model.model.trim()).filter(Boolean))
			const fresh = fetched.filter((model) => !names.has(model.id))
			if (fresh.length === 0) {
				setFetchError(labels.fetchEmpty)
				return
			}
			const additions = fresh.map((entry) => {
				const model = createCatalogModel(entry.id)
				if (entry.contextWindow !== undefined) model.contextWindow = entry.contextWindow
				if (entry.maxOutputTokens !== undefined) model.maxOutputTokens = entry.maxOutputTokens
				if (entry.image !== undefined) model.image = entry.image
				return model
			})
			setDraft((previous) => ({ ...previous, models: [...previous.models, ...additions] }))
			setExpandedId(additions[0].id)
			setLevelDraft('')
		} catch (error) {
			setFetchError(`${labels.fetchFailed}: ${describe(error)}`)
		} finally {
			setFetching(false)
		}
	}

	const addLevel = (model: CatalogModel) => {
		const values = levelDraft
			.split(',')
			.map((value) => value.trim())
			.filter((value) => value !== '')
		if (values.length === 0) return
		updateModel(model.id, {
			reasoningLevels: Array.from(new Set([...model.reasoningLevels, ...values])),
		})
		setLevelDraft('')
	}

	const removeLevel = (model: CatalogModel, value: string) => {
		updateModel(model.id, {
			reasoningLevels: model.reasoningLevels.filter((entry) => entry !== value),
		})
	}

	const save = () => {
		const nextIssue = validateProvider(draft)
		if (nextIssue) {
			setIssue(nextIssue)
			if (nextIssue.modelId) setExpandedId(nextIssue.modelId)
			return
		}
		onSave(draft)
	}

	const issueFor = (field: keyof ChatSettings, modelId?: string): string | null =>
		issue && issue.field === field && issue.modelId === modelId ? labels.issues[issue.reason] : null

	const configured = hasAPIKey(draft, settings)

	return (
		<>
			<fieldset className="rk-chat__settings-group">
				<div className="rk-chat__settings-row">
					<Field label={labels.providerName}>
						<input
							name="providerName"
							value={draft.name}
							placeholder={labels.provider}
							spellCheck={false}
							autoComplete="off"
							onChange={(event) => updateProvider({ name: event.target.value })}
						/>
					</Field>
					<Field label={labels.baseURL} error={issueFor('baseURL')}>
						<input
							name="baseURL"
							value={draft.baseURL}
							placeholder="https://api.openai.com/v1"
							spellCheck={false}
							autoComplete="off"
							onChange={(event) => updateProvider({ baseURL: event.target.value })}
						/>
					</Field>
				</div>

				<Field label={labels.apiKey} hint={configured ? labels.apiKeyConfigured : undefined}>
					<input
						name="apiKey"
						type="password"
						value={draft.apiKey}
						placeholder={labels.apiKeyPlaceholder}
						autoComplete="off"
						onChange={(event) => updateProvider({ apiKey: event.target.value })}
					/>
				</Field>
			</fieldset>

			<fieldset className="rk-chat__settings-group">
				<div className="rk-chat__settings-subhead">
					<span className="rk-chat__settings-subtitle">{labels.model}</span>
					<span className="rk-chat__settings-count">{draft.models.length}</span>
					<button
						type="button"
						className="rk-chat__action"
						disabled={fetching}
						onClick={() => void pullModels()}
					>
						{fetching ? labels.fetchingModels : labels.fetchModels}
					</button>
				</div>
				{fetchError && (
					<span className="rk-chat__field-error" role="alert">
						{fetchError}
					</span>
				)}

				{draft.models.length === 0 ? (
					<p className="rk-chat__settings-empty">{labels.modelEmpty}</p>
				) : (
					<div className="rk-chat__model-list">
						{draft.models.map((model) => {
							const open = expandedId === model.id
							return (
								<div
									className="rk-chat__model-item"
									data-open={open ? 'true' : undefined}
									key={model.id}
								>
									<div className="rk-chat__model-item-head">
										<button
											type="button"
											className="rk-chat__model-item-toggle"
											aria-expanded={open}
											onClick={() => toggleModel(model.id)}
										>
											<span className="rk-chat__model-item-name">
												{model.model.trim() || labels.model}
											</span>
											<span className="rk-chat__model-item-meta">
												{formatContextWindow(model.contextWindow)}
											</span>
										</button>
										<button
											type="button"
											className="rk-chat__action"
											data-tone="danger"
											onClick={() => removeModel(model.id)}
										>
											{labels.delete}
										</button>
									</div>

									{open && (
										<div className="rk-chat__model-item-body">
											<Field label={labels.model} error={issueFor('model', model.id)}>
												<input
													name="model"
													value={model.model}
													placeholder="gpt-5-mini"
													spellCheck={false}
													autoComplete="off"
													onChange={(event) => updateModel(model.id, { model: event.target.value })}
												/>
											</Field>

											<div className="rk-chat__settings-row">
												<Field
													label={labels.contextWindow}
													error={issueFor('contextWindow', model.id)}
												>
													<NumberInput
														name="contextWindow"
														value={model.contextWindow}
														onChange={(value) => updateModel(model.id, { contextWindow: value })}
													/>
												</Field>
												<Field label={labels.maxTokens} error={issueFor('maxTokens', model.id)}>
													<NumberInput
														name="maxTokens"
														value={model.maxOutputTokens}
														onChange={(value) => updateModel(model.id, { maxOutputTokens: value })}
													/>
												</Field>
											</div>

											<div className="rk-chat__settings-toggles">
												<Toggle
													name="image"
													label={labels.vision}
													checked={model.image}
													onChange={(checked) => updateModel(model.id, { image: checked })}
												/>
												<Toggle
													name="replayReasoning"
													label={labels.replayReasoning}
													checked={model.replayReasoning}
													onChange={(checked) =>
														updateModel(model.id, { replayReasoning: checked })
													}
												/>
											</div>

											<Field label={labels.temperature} error={issueFor('temperature', model.id)}>
												<NumberInput
													name="temperature"
													decimal
													value={model.temperature}
													onChange={(value) => updateModel(model.id, { temperature: value })}
												/>
											</Field>

											<div className="rk-chat__field">
												<span className="rk-chat__field-label">{labels.reasoningLevelList}</span>
												<div className="rk-chat__levels">
													{model.reasoningLevels.map((value) => (
														<span className="rk-chat__level" key={value}>
															{value}
															<button
																type="button"
																className="rk-chat__level-remove"
																aria-label={`${labels.remove} ${value}`}
																onClick={() => removeLevel(model, value)}
															>
																×
															</button>
														</span>
													))}
												</div>
												<div className="rk-chat__levels-add">
													<input
														name="reasoningLevels"
														value={levelDraft}
														placeholder="none, low, medium, high"
														spellCheck={false}
														autoComplete="off"
														onChange={(event) => setLevelDraft(event.target.value)}
														onKeyDown={(event) => {
															if (event.key !== 'Enter') return
															event.preventDefault()
															addLevel(model)
														}}
													/>
													<button
														type="button"
														className="rk-chat__action"
														onClick={() => addLevel(model)}
													>
														{labels.addReasoningLevel}
													</button>
												</div>
											</div>

											<fieldset className="rk-chat__settings-capabilities">
												<legend>{labels.capabilities}</legend>
												<Toggle
													name="tools"
													label={labels.tools}
													checked={model.tools}
													onChange={(checked) => updateModel(model.id, { tools: checked })}
												/>
												<Toggle
													name="streaming"
													label={labels.streaming}
													checked={model.streaming}
													onChange={(checked) => updateModel(model.id, { streaming: checked })}
												/>
												<Toggle
													name="namedToolChoice"
													label={labels.namedToolChoice}
													checked={model.namedToolChoice}
													onChange={(checked) =>
														updateModel(model.id, { namedToolChoice: checked })
													}
												/>
											</fieldset>
										</div>
									)}
								</div>
							)
						})}
					</div>
				)}

				<button type="button" className="rk-chat__add" onClick={addModel}>
					<ChatIcon name="plus" size={12} />
					{labels.addModel}
				</button>
			</fieldset>

			<footer className="rk-chat__settings-actions">
				<button type="button" className="rk-chat__action" onClick={onCancel}>
					{labels.cancel}
				</button>
				<button type="button" className="rk-chat__primary" onClick={save}>
					{labels.save}
				</button>
			</footer>
		</>
	)
}

interface DraftIssue {
	field: keyof ChatSettings
	reason: SettingsIssueCode
	modelId?: string
}

function validateProvider(provider: CatalogProvider): DraftIssue | null {
	if (!isHttpURL(provider.baseURL.trim())) {
		return { field: 'baseURL', reason: 'baseURL-invalid' }
	}
	for (const model of provider.models) {
		if (model.model.trim() === '') {
			return { field: 'model', reason: 'model-required', modelId: model.id }
		}
		if (!isPositiveInteger(model.contextWindow)) {
			return { field: 'contextWindow', reason: 'context-window-invalid', modelId: model.id }
		}
		if (model.maxOutputTokens !== undefined && !isPositiveInteger(model.maxOutputTokens)) {
			return { field: 'maxTokens', reason: 'max-tokens-invalid', modelId: model.id }
		}
		if (model.maxOutputTokens !== undefined && model.maxOutputTokens > model.contextWindow) {
			return { field: 'maxTokens', reason: 'max-tokens-over-context', modelId: model.id }
		}
		if (
			model.temperature !== undefined &&
			(!Number.isFinite(model.temperature) || model.temperature < 0 || model.temperature > 2)
		) {
			return { field: 'temperature', reason: 'temperature-invalid', modelId: model.id }
		}
	}
	return null
}

function hasAPIKey(provider: CatalogProvider, settings: ChatSettingsView): boolean {
	return (
		provider.apiKey.trim() !== '' ||
		(settings.hasApiKey &&
			normalizeBaseURL(provider.baseURL) === normalizeBaseURL(settings.baseURL))
	)
}

function isHttpURL(value: string): boolean {
	try {
		const url = new URL(value)
		return url.protocol === 'http:' || url.protocol === 'https:'
	} catch {
		return false
	}
}

function isPositiveInteger(value: number | undefined): value is number {
	return typeof value === 'number' && Number.isInteger(value) && value > 0
}

function describe(error: unknown): string {
	return error instanceof Error ? error.message : String(error)
}

function NumberInput({
	name,
	value,
	decimal,
	onChange,
}: {
	name: string
	value: number | undefined
	decimal?: boolean
	onChange: (value: number | undefined) => void
}) {
	const [text, setText] = useState(() =>
		value === undefined || !Number.isFinite(value) ? '' : String(value)
	)
	return (
		<input
			name={name}
			type="text"
			inputMode={decimal ? 'decimal' : 'numeric'}
			value={text}
			spellCheck={false}
			autoComplete="off"
			onChange={(event) => {
				const raw = event.target.value
				setText(raw)
				const trimmed = raw.trim()
				onChange(trimmed === '' ? undefined : Number(trimmed))
			}}
		/>
	)
}

function Field({
	label,
	hint,
	error,
	children,
}: {
	label: string
	hint?: string
	error?: string | null
	children: ReactNode
}) {
	return (
		<label className="rk-chat__field">
			<span className="rk-chat__field-label">{label}</span>
			{children}
			{hint && <span className="rk-chat__field-hint">{hint}</span>}
			{error && (
				<span className="rk-chat__field-error" role="alert">
					{error}
				</span>
			)}
		</label>
	)
}

function Toggle({
	name,
	label,
	checked,
	onChange,
}: {
	name: string
	label: string
	checked: boolean
	onChange: (checked: boolean) => void
}) {
	return (
		<label className="rk-chat__toggle">
			<input
				name={name}
				type="checkbox"
				checked={checked}
				onChange={(event) => onChange(event.target.checked)}
			/>
			<span>{label}</span>
		</label>
	)
}
