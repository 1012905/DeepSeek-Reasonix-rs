import { type ComponentProps, memo } from 'react'
import Markdown, { type Components, type ExtraProps } from 'react-markdown'
import remarkBreaks from 'remark-breaks'
import remarkGfm from 'remark-gfm'

import { cx } from './context'

export interface ChatMarkdownProps {
	text: string
	/** 流式输出中：末尾显示光标 */
	streaming?: boolean
	className?: string
}

type AnchorProps = ComponentProps<'a'> & ExtraProps
type ImageProps = ComponentProps<'img'> & ExtraProps
type TableProps = ComponentProps<'table'> & ExtraProps
type PreProps = ComponentProps<'pre'> & ExtraProps

const PLUGINS = [remarkGfm, remarkBreaks]

/** 只放行可安全打开的协议；`#` 留给脚注与页内锚点 */
function safeUrl(url: string): string {
	const trimmed = url.trim()
	if (trimmed.startsWith('#')) return trimmed
	return /^(?:https?|mailto):/i.test(trimmed) ? trimmed : ''
}

function codeLanguage(node: ExtraProps['node']): string {
	const child = node?.children[0]
	if (!child || child.type !== 'element') return ''
	const raw = child.properties.className
	const values = Array.isArray(raw) ? raw : []
	for (const value of values) {
		if (typeof value === 'string' && value.startsWith('language-')) {
			return value.slice('language-'.length)
		}
	}
	return ''
}

function MarkdownLink({ node: _node, href, children, ...rest }: AnchorProps) {
	if (!href) return <span className="rk-chat__md-plain-link">{children}</span>
	const external = !href.startsWith('#')
	return (
		<a
			{...rest}
			href={href}
			{...(external ? { target: '_blank', rel: 'noopener noreferrer' } : {})}
		>
			{children}
		</a>
	)
}

function MarkdownImage({ node: _node, src, alt, ...rest }: ImageProps) {
	if (!src || !/^https?:/i.test(src)) {
		return alt ? <span className="rk-chat__md-plain-link">{alt}</span> : null
	}
	return (
		<img
			{...rest}
			src={src}
			alt={alt ?? ''}
			loading="lazy"
			decoding="async"
			referrerPolicy="no-referrer"
		/>
	)
}

function MarkdownTable({ node: _node, children, ...rest }: TableProps) {
	return (
		<div className="rk-chat__md-table">
			<table {...rest}>{children}</table>
		</div>
	)
}

function MarkdownPre({ node, children, ...rest }: PreProps) {
	const language = codeLanguage(node)
	return (
		<div className="rk-chat__md-code" data-language={language || undefined}>
			<pre {...rest}>{children}</pre>
		</div>
	)
}

const COMPONENTS: Components = {
	a: MarkdownLink,
	img: MarkdownImage,
	pre: MarkdownPre,
	table: MarkdownTable,
}

/**
 * 助手正文的 Markdown 渲染
 *
 * `memo` 以 `text` 为界：流式增量只会重解析当前消息，历史消息保持不动
 */
export const ChatMarkdown = memo(function ChatMarkdown({
	text,
	streaming = false,
	className,
}: ChatMarkdownProps) {
	return (
		<div className={cx('rk-chat__md', className)} data-streaming={streaming ? '' : undefined}>
			<Markdown remarkPlugins={PLUGINS} components={COMPONENTS} skipHtml urlTransform={safeUrl}>
				{text}
			</Markdown>
		</div>
	)
})
