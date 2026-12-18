import { describe, expect, it, vi } from 'vitest'

import { SimulatorMask } from './SimulatorMask'

import styles from './SimulatorMask.module.css'

describe('SimulatorMask', () => {
	it('keeps the mask visible when shown again inside the hide animation window', () => {
		vi.useFakeTimers()
		const mask = new SimulatorMask()
		try {
			mask.show()
			mask.hide()
			vi.advanceTimersByTime(100)

			mask.show()
			vi.advanceTimersByTime(900)

			expect(mask.shown).toBe(true)
			expect(mask.wrapper.classList.contains(styles.visible)).toBe(true)
		} finally {
			mask.dispose()
			vi.useRealTimers()
		}
	})
})
