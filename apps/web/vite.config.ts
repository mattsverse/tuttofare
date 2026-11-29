import { defineConfig } from 'vite'
import react from '@vitejs/plugin-react'
import tailwindcss from '@tailwindcss/vite'
import { fileURLToPath } from 'node:url'

const apiProxy = process.env.VITE_API_PROXY ?? 'http://127.0.0.1:8787'

// https://vite.dev/config/
export default defineConfig({
  resolve: {
    alias: {
      '@': fileURLToPath(new URL('./src', import.meta.url)),
    },
  },
  plugins: [react(), tailwindcss()],
  server: {
    host: '127.0.0.1',
    port: 8888,
    strictPort: true,
    // The Rust server owns `/api`. Vite keeps the browser's Origin, which the server checks.
    proxy: { '/api': { target: apiProxy, ws: true } },
  },
})
