import { createFileRoute } from '@tanstack/react-router'
import { NotFound } from '@/components/NotFound'
import { pageHead } from '@/seo'
import { site } from '@/site'

// Prerendered to /404.html (vite.config.ts), the page static hosts serve for unknown paths.
export const Route = createFileRoute('/404')({
  head: () =>
    pageHead({
      title: `Page not found · ${site.name}`,
      description: 'This page does not exist.',
      path: '/404',
      noindex: true,
    }),
  component: NotFound,
})
