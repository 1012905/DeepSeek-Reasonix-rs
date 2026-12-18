import { defineConfig } from 'vitest/config'

export default defineConfig({
	test: {
		name: 'code-runtime',
		include: ['src/**/*.test.ts'],
		silent: 'passed-only',
	},
})
