import { defineConfig } from 'vitest/config'

export default defineConfig({
	test: {
		name: 'chat-core',
		include: ['src/**/*.test.ts'],
		silent: 'passed-only',
	},
})
