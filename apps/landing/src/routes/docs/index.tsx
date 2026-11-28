import { createFileRoute } from '@tanstack/react-router'
import { DocPage } from '@/components/DocPage'
import { findDoc } from '@/docs'
import { site } from '@/site'

export const Route = createFileRoute('/docs/')({
  loader: async () => ({ description: (await import('@/docs')).findDoc('introduction')?.description }),
  head: ({ loaderData }) => ({
    meta: [
      { title: `Docs · ${site.name}` },
      { name: 'description', content: loaderData?.description ?? site.description },
    ],
  }),
  component: Introduction,
})

function Introduction() {
  const doc = findDoc('introduction')
  return doc ? <DocPage doc={doc} /> : null
}
