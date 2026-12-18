/**
 * happy-dom 没有布局：为 DOM 提取与元素操作注入最小几何信息
 */
export interface Box {
	left: number
	top: number
	width: number
	height: number
}

const boxes = new WeakMap<Element, Box>()
const DEFAULT_BOX: Box = { left: 0, top: 0, width: 100, height: 40 }

export function setBox(element: Element, box: Box): void {
	boxes.set(element, box)
}

function toRect(box: Box): DOMRect {
	return {
		left: box.left,
		top: box.top,
		width: box.width,
		height: box.height,
		right: box.left + box.width,
		bottom: box.top + box.height,
		x: box.left,
		y: box.top,
		toJSON() {
			return this
		},
	} as DOMRect
}

function boxAt(x: number, y: number): Element | null {
	let found: Element | null = null
	for (const element of document.querySelectorAll('*')) {
		const box = boxes.get(element)
		if (!box) continue
		if (x >= box.left && x <= box.left + box.width && y >= box.top && y <= box.top + box.height) {
			found = element
		}
	}
	return found
}

/** 安装布局桩，返回还原函数 */
export function installLayout(): () => void {
	const proto = HTMLElement.prototype
	const originalOffsetWidth = Object.getOwnPropertyDescriptor(proto, 'offsetWidth')
	const originalOffsetHeight = Object.getOwnPropertyDescriptor(proto, 'offsetHeight')
	// eslint-disable-next-line @typescript-eslint/unbound-method
	const originalGetBoundingClientRect = proto.getBoundingClientRect
	// eslint-disable-next-line @typescript-eslint/unbound-method
	const originalGetClientRects = proto.getClientRects
	// eslint-disable-next-line @typescript-eslint/unbound-method
	const originalElementFromPoint = document.elementFromPoint

	Object.defineProperty(proto, 'offsetWidth', {
		configurable: true,
		get() {
			return (boxes.get(this) ?? DEFAULT_BOX).width
		},
	})
	Object.defineProperty(proto, 'offsetHeight', {
		configurable: true,
		get() {
			return (boxes.get(this) ?? DEFAULT_BOX).height
		},
	})
	proto.getBoundingClientRect = function () {
		return toRect(boxes.get(this) ?? DEFAULT_BOX)
	}
	proto.getClientRects = function () {
		return [this.getBoundingClientRect()] as unknown as DOMRectList
	}
	document.elementFromPoint = (x: number, y: number) => {
		const element = boxAt(x, y)
		return element instanceof HTMLElement ? element : null
	}

	return () => {
		if (originalOffsetWidth) {
			Object.defineProperty(proto, 'offsetWidth', originalOffsetWidth)
		}
		if (originalOffsetHeight) {
			Object.defineProperty(proto, 'offsetHeight', originalOffsetHeight)
		}
		proto.getBoundingClientRect = originalGetBoundingClientRect
		proto.getClientRects = originalGetClientRects
		document.elementFromPoint = originalElementFromPoint
	}
}

/** 从简化 DOM 文本中取出某个元素的索引 */
export function indexOfElement(content: string, label: string): number {
	const line = content.split('\n').find((item) => item.includes(label))
	if (!line) throw new Error(`Element "${label}" not found in browser state`)
	const match = /\[(\d+)\]/.exec(line)
	if (!match) throw new Error(`Element "${label}" has no index`)
	return Number(match[1])
}
