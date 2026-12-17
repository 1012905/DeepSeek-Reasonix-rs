import type { AgentMessage } from '@rikka-agentjs/agent'
import { describe, expect, it } from 'vitest'

import { messageImages, messageText, previewArguments, projectItems } from './items'

function user(
	id: string,
	content: Extract<AgentMessage, { role: 'user' }>['content']
): AgentMessage {
	return { id, role: 'user', content, createdAt: 1 }
}

describe('消息文本与图片提取', () => {
	it('纯文本消息原样返回', () => {
		expect(messageText('hello')).toBe('hello')
		expect(messageImages('hello')).toEqual([])
	})

	it('文本 part 拼接，图片单独提取', () => {
		const content = [
			{ type: 'text' as const, text: '看图' },
			{ type: 'image' as const, url: 'data:image/png;base64,AAA' },
		]
		expect(messageText(content)).toBe('看图')
		expect(messageImages(content)).toEqual(['data:image/png;base64,AAA'])
	})
})

describe('参数摘要', () => {
	it('压缩 JSON 空白', () => {
		expect(previewArguments('{\n  "a": 1\n}')).toBe('{"a":1}')
	})

	it('非法 JSON 只做单行化', () => {
		expect(previewArguments('not json\nhere')).toBe('not json here')
	})

	it('超长参数截断', () => {
		const preview = previewArguments(JSON.stringify({ text: 'x'.repeat(200) }))
		expect(preview.endsWith('…')).toBe(true)
		expect(preview.length).toBeLessThanOrEqual(121)
	})
})

describe('projectItems', () => {
	it('把用户消息与助手消息投影成渲染项', () => {
		const messages: AgentMessage[] = [
			user('u1', '你好'),
			{ id: 'a1', role: 'assistant', content: '在', createdAt: 2 },
		]

		expect(projectItems(messages, null)).toEqual([
			{ kind: 'user', id: 'u1', text: '你好', images: [], createdAt: 1 },
			{
				kind: 'assistant',
				id: 'a1',
				text: '在',
				interrupted: false,
				streaming: false,
				tools: [],
				createdAt: 2,
			},
		])
	})

	it('配对工具结果，未返回结果的调用标记 pending', () => {
		const messages: AgentMessage[] = [
			{
				id: 'a1',
				role: 'assistant',
				content: null,
				toolCalls: [
					{ id: 'c1', name: 'read', arguments: '{"path":"a"}' },
					{ id: 'c2', name: 'write', arguments: '{}' },
				],
				createdAt: 2,
			},
			{ id: 't1', role: 'tool', toolCallId: 'c1', content: 'ok', createdAt: 3 },
			{ id: 't2', role: 'tool', toolCallId: 'c2', content: 'boom', isError: true, createdAt: 4 },
		]

		const [item] = projectItems(messages, null)

		expect(item.kind).toBe('assistant')
		if (item.kind !== 'assistant') return
		expect(item.tools).toEqual([
			{
				id: 'c1',
				name: 'read',
				arguments: '{"path":"a"}',
				preview: '{"path":"a"}',
				status: 'done',
				content: 'ok',
			},
			{
				id: 'c2',
				name: 'write',
				arguments: '{}',
				preview: '{}',
				status: 'error',
				content: 'boom',
			},
		])
	})

	it('没有结果的调用是 pending', () => {
		const messages: AgentMessage[] = [
			{
				id: 'a1',
				role: 'assistant',
				content: null,
				toolCalls: [{ id: 'c1', name: 'read', arguments: '{}' }],
				createdAt: 2,
			},
		]

		const [item] = projectItems(messages, null)

		expect(item.kind === 'assistant' && item.tools[0].status).toBe('pending')
	})

	it('保留中止标记与思考内容', () => {
		const messages: AgentMessage[] = [
			{
				id: 'a1',
				role: 'assistant',
				content: '半截',
				reasoning: '想了想',
				interrupted: true,
				createdAt: 2,
			},
		]

		const [item] = projectItems(messages, null)

		expect(item).toMatchObject({
			kind: 'assistant',
			text: '半截',
			reasoning: '想了想',
			interrupted: true,
		})
	})

	it('压缩摘要作为 summary 项，普通 system 消息被跳过', () => {
		const messages: AgentMessage[] = [
			{ id: 's0', role: 'system', content: 'ignored', createdAt: 1 },
			{ id: 's1', role: 'system', content: '摘要', source: 'compression', createdAt: 2 },
		]

		expect(projectItems(messages, null)).toEqual([
			{ kind: 'summary', id: 's1', text: '摘要', createdAt: 2 },
		])
	})

	it('孤立的 tool 消息不渲染', () => {
		const messages: AgentMessage[] = [
			{ id: 't1', role: 'tool', toolCallId: 'c1', content: 'orphan', createdAt: 1 },
		]

		expect(projectItems(messages, null)).toEqual([])
	})

	it('流式草稿追加为 assistant 项', () => {
		const messages: AgentMessage[] = [user('u1', 'hi')]

		const items = projectItems(messages, { messageId: 'm1', text: 'Hel', reasoning: '想' })

		expect(items.at(-1)).toEqual({
			kind: 'assistant',
			id: 'm1',
			text: 'Hel',
			reasoning: '想',
			interrupted: false,
			streaming: true,
			tools: [],
			createdAt: 0,
		})
	})

	it('草稿已落库时不再重复追加', () => {
		const messages: AgentMessage[] = [
			{ id: 'm1', role: 'assistant', content: 'Hello', createdAt: 2 },
		]

		const items = projectItems(messages, { messageId: 'm1', text: 'Hello' })

		expect(items).toHaveLength(1)
		expect(items[0].kind === 'assistant' && items[0].streaming).toBe(false)
	})
})
