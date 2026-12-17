import { defineConfig } from 'vitest/config'

export default defineConfig({
	test: {
		name: 'browser',
		environment: 'happy-dom',
		include: ['src/**/*.test.ts'],
		silent: 'passed-only',
	},
})
