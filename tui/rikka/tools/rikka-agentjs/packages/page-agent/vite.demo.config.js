// @ts-check
import { dirname, resolve } from 'path'
import { fileURLToPath } from 'url'
import { defineConfig } from 'vite'
import cssInjectedByJsPlugin from 'vite-plugin-css-injected-by-js'

const __dirname = dirname(fileURLToPath(import.meta.url))

// 注入页面即可运行的 IIFE demo，不参与发布物
export default defineConfig({
	clearScreen: false,
	plugins: [cssInjectedByJsPlugin({ relativeCSSInjection: true })],
	publicDir: false,
	build: {
		lib: {
			entry: resolve(__dirname, 'src/demo.ts'),
			name: 'RikkaAgentjsDemo',
			fileName: () => 'rikka-agentjs.demo.js',
			formats: ['iife'],
		},
		outDir: resolve(__dirname, 'dist', 'demo'),
		cssCodeSplit: true,
		rollupOptions: {
			onwarn: function (message, handler) {
				if (message.code === 'EVAL') return
				handler(message)
			},
		},
	},
	define: {
		'process.env.NODE_ENV': '"production"',
	},
})
