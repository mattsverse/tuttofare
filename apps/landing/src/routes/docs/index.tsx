import { createFileRoute } from '@tanstack/react-router'
import { DocPage } from '@/components/DocPage'
import { findDoc } from '@/docs'
import { pageHead } from '@/seo'
import { site } from '@/site'

export const Route = createFileRoute('/docs/')({
  loader: async () => ({ description: (await import('@/docs')).findDoc('introduction')?.description }),
  head: ({ loaderData }) =>
    pageHead({
      title: `Docs · ${site.name}`,
      description: loaderData?.description ?? site.description,
      path: '/docs',
    }),
  component: Introduction,
})

function Introduction() {
  const doc = findDoc('introduction')
  return doc ? <DocPage doc={doc} /> : null
}
