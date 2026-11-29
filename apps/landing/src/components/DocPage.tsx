import { Link } from '@tanstack/react-router'
import { ArrowLeftIcon, ArrowRightIcon } from 'lucide-react'
import { type Doc, neighbours } from '@/docs'
import { site } from '@/site'

/** One documentation page: the prerendered Markdown, its outline and links to the pages around it. */
export function DocPage({ doc }: { doc: Doc }) {
  const { previous, next } = neighbours(doc.slug)

  return (
    <div className="flex gap-10 py-10 lg:py-14">
      <article className="min-w-0 flex-1">
        <header className="mb-10">
          <h1 className="text-3xl font-semibold tracking-[-0.03em] sm:text-4xl">{doc.title}</h1>
          {doc.description && <p className="mt-4 text-lg leading-8 text-muted-foreground">{doc.description}</p>}
        </header>
        {/* Our own HTML, rendered at build time from content/docs (content-collections.ts). */}
        {/* react-doctor-disable-next-line react-doctor/dangerous-html-sink */}
        <div className="prose" dangerouslySetInnerHTML={{ __html: doc.html }} />
        <footer className="mt-16 grid gap-6 border-t pt-8">
          <div className="grid gap-3 sm:grid-cols-2">
            {previous ? <PageLink page={previous} direction="previous" /> : <span />}
            {next && <PageLink page={next} direction="next" />}
          </div>
          <a
            href={`${site.repo}/edit/main/apps/landing/content/docs/${doc.slug}.md`}
            className="text-sm text-muted-foreground hover:text-foreground"
          >
            Edit this page on GitHub
          </a>
        </footer>
      </article>
      {doc.headings.length > 1 && (
        <aside className="sticky top-16 hidden h-[calc(100dvh-4rem)] w-48 shrink-0 overflow-y-auto pt-2 xl:block">
          <p className="mb-3 text-xs font-semibold tracking-wide text-muted-foreground uppercase">On this page</p>
          <ul className="grid gap-2 text-sm">
            {doc.headings.map((heading) => (
              <li key={heading.id} className={heading.depth === 3 ? 'pl-3' : ''}>
                <a href={`#${heading.id}`} className="text-muted-foreground transition-colors hover:text-foreground">
                  {heading.text}
                </a>
              </li>
            ))}
          </ul>
        </aside>
      )}
    </div>
  )
}

function PageLink({ page, direction }: { page: { slug: string; title: string }; direction: 'previous' | 'next' }) {
  const className =
    'group grid gap-1 rounded-xl border p-4 transition-colors hover:bg-muted' + (direction === 'next' ? ' text-right sm:col-start-2' : '')
  const label = (
    <span className="inline-flex items-center gap-1 text-xs text-muted-foreground">
      {direction === 'previous' && <ArrowLeftIcon className="size-3" />}
      {direction === 'previous' ? 'Previous' : 'Next'}
      {direction === 'next' && <ArrowRightIcon className="size-3" />}
    </span>
  )
  const title = <span className="font-medium">{page.title}</span>
  return page.slug === 'introduction' ? (
    <Link to="/docs" className={className}>
      {label}
      {title}
    </Link>
  ) : (
    <Link to="/docs/$slug" params={{ slug: page.slug }} className={className}>
      {label}
      {title}
    </Link>
  )
}
