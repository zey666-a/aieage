import { defineConfig } from 'vite'
import vue from '@vitejs/plugin-vue'

// 开发 / 预览时把 /api 转发到后端（radar-web 默认监听 127.0.0.1:7020）。
// changeOrigin 保持为 false：保留浏览器的 Host，SSE（/api/public/events）同样走这条代理。
const proxy = {
  '/api': {
    target: 'http://127.0.0.1:7020',
    changeOrigin: false,
  },
}

export default defineConfig({
  plugins: [vue()],
  server: {
    port: 5173,
    strictPort: false,
    proxy,
  },
  preview: {
    port: 4173,
    proxy,
  },
  build: {
    outDir: 'dist',
    emptyOutDir: true,
    sourcemap: false,
    chunkSizeWarningLimit: 600,
  },
})
