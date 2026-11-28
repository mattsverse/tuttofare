import { createFileRoute, notFound, redirect } from '@tanstack/react-router'
import { DocPage } from '@/components/DocPage'
import { findDoc } from '@/docs'
import { pageHead } from '@/seo'
import { site } from '@/site'

// Loaders and head stay in the main bundle, so they load the docs lazily and return only what the
// head needs; the component (code-split) reads the page itself.
export const Route = createFileRoute('/docs/$slug')({
  loader: async ({ params }) => {
    if (params.slug === 'introduction') throw redirect({ to: '/docs' })
    const doc = (await import('@/docs')).findDoc(params.slug)
    if (!doc) throw notFound()
    return { title: doc.title, description: doc.description }
  },
  head: ({ loaderData, params }) =>
    pageHead({
      title: loaderData ? `${loaderData.title} · ${site.name} docs` : `Docs · ${site.name}`,
      description: loaderData?.description ?? site.description,
      path: `/docs/${params.slug}`,
    }),
  component: Doc,
})

function Doc() {
  const doc = findDoc(Route.useParams().slug)
  return doc ? <DocPage key={doc.slug} doc={doc} /> : null
}
