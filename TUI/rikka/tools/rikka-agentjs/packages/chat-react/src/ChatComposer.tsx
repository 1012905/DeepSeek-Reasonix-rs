import type { ChatSession } from '@rikka-agentjs/chat-core'
import { type ClipboardEvent, type KeyboardEvent, useLayoutEffect, useRef, useState } from 'react'

import { ChatModelPicker } from './ChatModelPicker'
import { cx, useChatLabels } from './context'
import { ChatIcon } from './icons'
import { ModelCatalogStore } from './modelCatalog'
import { useChatSession } from './useChatSession'
import type { ChatSettingsTarget } from './useChatSettings'

export interface ChatComposerProps {
	session: ChatSession
	/** 设置应用目标；会话组模式下传 workspace.settings */
	settingsTarget?: ChatSettingsTarget
	/** 编辑态：文案切换为「编辑后重发」 */
	editing?: boolean
	/** 覆盖默认的 session.submit */
	onSubmit?: () => void | Promise<void>
	onCancelEdit?: () => void
	/** 是否显示发送按钮左侧的模型与思考选择，默认 true */
	showModel?: boolean
	/** 模型目录存储；不传时用 localStorage */
	modelCatalog?: ModelCatalogStore
	/** 工作区里其他会话正在运行：仍可编辑草稿，但不能发送 */
	disabled?: boolean
	className?: string
}

/** 从剪贴板取图片文件；优先 items，缺失时回落到 files */
function clipboardImages(data: DataTransfer): File[] {
	const fromItems = Array.from(data.items)
		.filter((item) => item.kind === 'file')
		.map((item) => item.getAsFile())
		.filter((file): file is File => file !== null)
	const files = fromItems.length > 0 ? fromItems : Array.from(data.files)
	return files.filter((file) => file.type.startsWith('image/'))
}

/** 输入区：Enter 发送、Shift + Enter 换行、输入法保护、自动增高、粘贴或选择图片 */
export function ChatComposer({
	session,
	settingsTarget = session,
	editing = false,
	onSubmit,
	onCancelEdit,
	showModel = true,
	modelCatalog,
	disabled = false,
	className,
}: ChatComposerProps) {
	const snapshot = useChatSession(session)
	const labels = useChatLabels()
	const [fallbackCatalog] = useState(() => new ModelCatalogStore())
	const inputRef = useRef<HTMLTextAreaElement>(null)
	const fileRef = useRef<HTMLInputElement>(null)
	const composing = useRef(false)

	useLayoutEffect(() => {
		const node = inputRef.current
		if (!node) return
		node.style.height = 'auto'
		node.style.height = `${Math.min(node.scrollHeight, 160)}px`
	}, [snapshot.draft.text])

	const submit = () => {
		if (disabled || !snapshot.canSubmit) return
		void (onSubmit ? onSubmit() : session.submit())
	}

	const onKeyDown = (event: KeyboardEvent<HTMLTextAreaElement>) => {
		if (event.key !== 'Enter' || event.shiftKey) return
		if (composing.current || event.nativeEvent.isComposing) return
		event.preventDefault()
		submit()
	}

	const onPaste = (event: ClipboardEvent<HTMLTextAreaElement>) => {
		if (!snapshot.canAttachImages) return
		const images = clipboardImages(event.clipboardData)
		if (images.length === 0) return
		// 纯图片剪贴板不带文本，拦下默认行为避免塞入文件名
		if (event.clipboardData.getData('text/plain') === '') event.preventDefault()
		void session.addImages(images)
	}

	return (
		<form
			className={cx('rk-chat__compose', className)}
			onSubmit={(event) => {
				event.preventDefault()
				submit()
			}}
		>
			{editing && (
				<div className="rk-chat__editing">
					<span>{labels.editing}</span>
					<button type="button" className="rk-chat__action" onClick={onCancelEdit}>
						{labels.cancel}
					</button>
				</div>
			)}

			{snapshot.draft.attachments.length > 0 && (
				<ul className="rk-chat__attachments">
					{snapshot.draft.attachments.map((attachment) => (
						<li className="rk-chat__attachment" key={attachment.id}>
							<img
								className="rk-chat__attachment-image"
								src={attachment.url}
								alt={attachment.name}
							/>
							<button
								type="button"
								className="rk-chat__attachment-remove"
								aria-label={`${labels.removeAttachment} ${attachment.name}`}
								onClick={() => session.removeImage(attachment.id)}
							>
								×
							</button>
						</li>
					))}
				</ul>
			)}

			<div className="rk-chat__compose-box">
				<textarea
					ref={inputRef}
					className="rk-chat__input"
					rows={1}
					value={snapshot.draft.text}
					placeholder={snapshot.busy ? labels.busyPlaceholder : labels.placeholder}
					aria-label={labels.placeholder}
					onChange={(event) => session.setDraft(event.target.value)}
					onKeyDown={onKeyDown}
					onPaste={onPaste}
					onCompositionStart={() => {
						composing.current = true
					}}
					onCompositionEnd={() => {
						composing.current = false
					}}
				/>

				<div className="rk-chat__compose-bar">
					{snapshot.settings.vision && (
						<>
							<input
								ref={fileRef}
								className="rk-chat__file"
								type="file"
								accept="image/*"
								multiple
								tabIndex={-1}
								onChange={(event) => {
									const files = Array.from(event.target.files ?? [])
									event.target.value = ''
									if (files.length > 0) void session.addImages(files)
								}}
							/>
							<button
								type="button"
								className="rk-chat__compose-tool"
								title={labels.vision}
								disabled={!snapshot.canAttachImages}
								onClick={() => fileRef.current?.click()}
							>
								<ChatIcon name="attach" size={16} />
								<span className="rk-chat__sr-only">{labels.vision}</span>
							</button>
						</>
					)}

					<span className="rk-chat__compose-spacer" />

					{showModel && (
						<ChatModelPicker
							session={session}
							target={settingsTarget}
							modelCatalog={modelCatalog ?? fallbackCatalog}
						/>
					)}

					{snapshot.canStop ? (
						<button
							type="button"
							className="rk-chat__send"
							data-variant="stop"
							onClick={() => session.stop()}
						>
							<ChatIcon name="stop" size={16} />
							<span className="rk-chat__sr-only">{labels.stop}</span>
						</button>
					) : (
						<button
							type="submit"
							className="rk-chat__send"
							disabled={disabled || !snapshot.canSubmit}
						>
							<ChatIcon name="send" size={16} />
							<span className="rk-chat__sr-only">{labels.send}</span>
						</button>
					)}
				</div>
			</div>
		</form>
	)
}
