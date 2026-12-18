import { defineConfig } from 'vitest/config';
import react from '@vitejs/plugin-react';

export default defineConfig({
  plugins: [react()],
  base: './',
  // SDK 包的 tsconfig target 是 es2025，termgrid 的 Vite 5（esbuild 0.21）不认，统一降到 es2022
  esbuild: {
    target: 'es2022',
    tsconfigRaw: {
      compilerOptions: {
        target: 'ES2022',
        useDefineForClassFields: true,
      },
    },
  },
  server: {
    port: 5173,
    strictPort: true,
    watch: {
      ignored: ['**/reference/**', '**/src-tauri/**'],
    },
  },
  optimizeDeps: {
    entries: ['index.html'],
  },
  test: {
    include: ['tests/**/*.test.ts'],
    exclude: ['reference/**', 'node_modules/**', 'dist/**'],
  },
});
