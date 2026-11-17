import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';
import tailwindcss from '@tailwindcss/vite';
import { fileURLToPath } from 'node:url';
import path from 'node:path';

const root = path.dirname(fileURLToPath(import.meta.url));
const repo = path.resolve(root, '../..');

export default defineConfig({
  plugins: [react(), tailwindcss()],
  resolve: {
    alias: {
      '@': path.resolve(root, 'src'),
      // 复用仓库既有运行时/模块（单一事实源，不复制代码）
      '@rtcl/ui-runtime': path.resolve(repo, 'crates/rtcl-wasm/www/ui-runtime.js'),
      '@rtcl/regexpmod': path.resolve(repo, 'crates/rtcl-wasm/www/regexpmod.js'),
      '@rtcl/wasm': path.resolve(repo, 'crates/rtcl-wasm/pkg/rtcl_wasm.js'),
      '@templates': path.resolve(repo, 'crates/rtcl-wasm/www/designer/templates'),
    },
  },
  server: {
    port: 5174,
    fs: { allow: [repo] },
  },
  build: { outDir: 'dist', sourcemap: true },
  test: { environment: 'node', include: ['src/**/*.test.ts'] },
});
