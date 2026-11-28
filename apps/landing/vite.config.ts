import { fileURLToPath } from 'node:url'
import contentCollections from '@content-collections/vite'
import tailwindcss from '@tailwindcss/vite'
import { tanstackStart } from '@tanstack/react-start/plugin/vite'
import react from '@vitejs/plugin-react'
import { defineConfig } from 'vite'
import { avatars } from './plugins/avatars.ts'

// Every page is prerendered to static HTML (dist/client), so the site needs no server at runtime.
export default defineConfig({
  resolve: {
    alias: { '@': fileURLToPath(new URL('./src', import.meta.url)) },
  },
  server: { host: '127.0.0.1', port: 8899, strictPort: true },
  plugins: [
    contentCollections(),
    avatars(),
    tailwindcss(),
    tanstackStart({
      prerender: { enabled: true, crawlLinks: true, failOnError: true },
      sitemap: { enabled: false },
    }),
    react(),
  ],
})
