import { fileURLToPath } from 'node:url'
import contentCollections from '@content-collections/vite'
import tailwindcss from '@tailwindcss/vite'
import { tanstackStart } from '@tanstack/react-start/plugin/vite'
import react from '@vitejs/plugin-react'
import { defineConfig } from 'vite'
import { avatars } from './plugins/avatars.ts'
import { seoAssets } from './plugins/seo-assets.ts'

// Every page is prerendered to static HTML (dist/client), so the site needs no server at runtime.
export default defineConfig({
  resolve: {
    alias: { '@': fileURLToPath(new URL('./src', import.meta.url)) },
  },
  server: { host: '127.0.0.1', port: 8899, strictPort: true },
  plugins: [
    contentCollections(),
    avatars(),
    seoAssets({ docsDir: fileURLToPath(new URL('./content/docs', import.meta.url)) }),
    tailwindcss(),
    tanstackStart({
      // Crawling from / finds every page. `#section` links are the same pages, so they are skipped.
      prerender: {
        enabled: true,
        crawlLinks: true,
        failOnError: true,
        filter: (page) => !page.path.includes('#'),
      },
      // The page static hosts serve for unknown paths.
      pages: [{ path: '/404', prerender: { outputPath: '/404', autoSubfolderIndex: false } }],
      // plugins/seo-assets.ts writes sitemap.xml from the docs, without the duplicates crawling finds.
      sitemap: { enabled: false },
    }),
    react(),
  ],
})
