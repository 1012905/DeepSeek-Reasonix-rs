import react from '@vitejs/plugin-react'
import { defineConfig } from 'vite'

export default defineConfig({
  base: './',
  plugins: [react()],
  resolve: {
    dedupe: ['react', 'react-dom'],
  },
  // SDK 包的 tsconfig target 是 es2025，demo 的 vite 5（esbuild 0.21）不认，统一降到 es2022
  esbuild: {
    target: 'es2022',
    tsconfigRaw: {
      compilerOptions: {
        target: 'ES2022',
        useDefineForClassFields: true,
      },
    },
  },
})
