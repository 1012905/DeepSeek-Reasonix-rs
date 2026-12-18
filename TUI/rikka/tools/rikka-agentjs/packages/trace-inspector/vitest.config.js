import { defineConfig } from 'vitest/config'

export default defineConfig({
	test: {
		name: 'trace-inspector',
		environment: 'happy-dom',
		include: ['src/**/*.test.ts', 'src/**/*.test.tsx'],
		silent: 'passed-only',
	},
})
