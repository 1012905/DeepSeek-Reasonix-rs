import { describe, expect, it } from 'vitest'

import { ChatMarkdown } from './ChatMarkdown'
import { mount } from './testUtils'

describe('ChatMarkdown', () => {
	it('渲染标题、强调、行内代码与带语言的代码块', async () => {
		const text = ['# 标题', '', '**粗体** 与 `code`', '', '```ts', 'const a = 1', '```'].join('\n')
		const { container } = await mount(<ChatMarkdown text={text} />)

		expect(container.querySelector('h1')?.textContent).toBe('标题')
		expect(container.querySelector('strong')?.textContent).toBe('粗体')
		expect(container.querySelector('p code')?.textContent).toBe('code')
		const block = container.querySelector('.rk-chat__md-code')
		expect(block?.getAttribute('data-language')).toBe('ts')
		expect(block?.querySelector('pre')?.textContent).toContain('const a = 1')
	})

	it('渲染 GFM 表格与任务列表', async () => {
		const text = [
			'| 名称 | 值 |',
			'| :--- | ---: |',
			'| a | 1 |',
			'',
			'- [x] 完成',
			'- [ ] 未完成',
		].join('\n')
		const { container } = await mount(<ChatMarkdown text={text} />)

		expect(container.querySelectorAll('th')).toHaveLength(2)
		expect(container.querySelectorAll('tbody td')).toHaveLength(2)
		const headers = container.querySelectorAll('th')
		expect(headers[0]?.getAttribute('style')).toContain('text-align: left')
		expect(headers[1]?.getAttribute('style')).toContain('text-align: right')
		const boxes = container.querySelectorAll<HTMLInputElement>('input[type="checkbox"]')
		expect(boxes).toHaveLength(2)
		expect(boxes[0]?.checked).toBe(true)
		expect(boxes[0]?.disabled).toBe(true)
		expect(boxes[0]?.parentElement?.tagName).toBe('LI')
		expect(boxes[1]?.checked).toBe(false)
	})

	it('单换行保留为换行', async () => {
		const { container } = await mount(<ChatMarkdown text={'第一行\n第二行'} />)

		expect(container.querySelector('p br')).not.toBeNull()
		expect(container.querySelector('p')?.textContent).toContain('第一行')
		expect(container.querySelector('p')?.textContent).toContain('第二行')
	})

	it('链接只放行白名单协议，页内锚点不新开', async () => {
		const text = '[外链](https://example.com) [坏链](javascript:alert(1)) [锚点](#note)'
		const { container } = await mount(<ChatMarkdown text={text} />)

		const links = container.querySelectorAll('a')
		expect(links).toHaveLength(2)
		expect(links[0]?.getAttribute('href')).toBe('https://example.com')
		expect(links[0]?.getAttribute('target')).toBe('_blank')
		expect(links[0]?.getAttribute('rel')).toBe('noopener noreferrer')
		expect(links[1]?.getAttribute('href')).toBe('#note')
		expect(links[1]?.hasAttribute('target')).toBe(false)
		expect(container.querySelector('.rk-chat__md-plain-link')?.textContent).toBe('坏链')
	})

	it('原始 HTML 不生成元素，事件属性不落地', async () => {
		const text = '<img src="x" onerror="alert(1)"> <b>粗</b>'
		const { container } = await mount(<ChatMarkdown text={text} />)

		expect(container.querySelector('img')).toBeNull()
		expect(container.querySelector('b')).toBeNull()
		expect(container.textContent).toContain('粗')
		expect(container.innerHTML).not.toContain('onerror')
	})

	it('图片只放行 http(s)，其余降级为文字', async () => {
		const text = '![好图](https://example.com/a.png) ![坏图](data:image/png;base64,AAAA)'
		const { container } = await mount(<ChatMarkdown text={text} />)

		const images = container.querySelectorAll('img')
		expect(images).toHaveLength(1)
		expect(images[0]?.getAttribute('src')).toBe('https://example.com/a.png')
		expect(images[0]?.getAttribute('loading')).toBe('lazy')
		expect(images[0]?.getAttribute('referrerpolicy')).toBe('no-referrer')
		expect(container.textContent).toContain('坏图')
	})

	it('流式未闭合代码块可渲染并标记状态', async () => {
		const { container } = await mount(<ChatMarkdown text={'```ts\nconst a = 1'} streaming />)

		expect(container.querySelector('.rk-chat__md')?.hasAttribute('data-streaming')).toBe(true)
		const block = container.querySelector('.rk-chat__md-code')
		expect(block?.getAttribute('data-language')).toBe('ts')
		expect(block?.textContent).toContain('const a = 1')
	})
})
