import { defineCollection, defineConfig } from '@content-collections/core'
import { z } from 'zod'
import { highlighter, render } from './lib/markdown.ts'
import { DOC_GROUPS } from './src/doc-groups.ts'

/**
 * `content/docs/*.md`, one page each at `/docs/<file name>` (`introduction` is `/docs`). The front
 * matter places the page in the sidebar; the body is rendered to HTML here, at build time.
 */
const docs = defineCollection({
  name: 'docs',
  directory: 'content/docs',
  include: '*.md',
  schema: z.object({
    title: z.string().min(1),
    description: z.string().min(1),
    group: z.enum(DOC_GROUPS),
    order: z.number().int().positive(),
    content: z.string(),
  }),
  transform: async ({ content, _meta, ...page }) => ({
    ...page,
    slug: _meta.path,
    ...render(content, await highlighter()),
  }),
})

export default defineConfig({
  content: [docs],
})
