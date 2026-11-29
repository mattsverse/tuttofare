import { createFileRoute, Link, Outlet } from '@tanstack/react-router'
import { docGroups } from '@/docs'

export const Route = createFileRoute('/docs')({
  component: DocsLayout,
})

function DocsLayout() {
  return (
    <div className="mx-auto flex w-full max-w-6xl flex-1 gap-10 px-4 sm:px-6">
      <aside className="sticky top-16 hidden h-[calc(100dvh-4rem)] w-56 shrink-0 overflow-y-auto py-10 lg:block">
        <DocsNav />
      </aside>
      <div className="min-w-0 flex-1">
        <details className="group mt-6 rounded-xl border bg-card lg:hidden">
          <summary className="cursor-pointer list-none px-4 py-3 text-sm font-medium">
            Documentation menu
            <span className="float-right text-muted-foreground transition-transform group-open:rotate-90">›</span>
          </summary>
          <div className="border-t px-4 py-4">
            <DocsNav />
          </div>
        </details>
        <Outlet />
      </div>
    </div>
  )
}

function DocsNav() {
  return (
    <nav className="grid gap-7 text-sm">
      {docGroups.map((group) => (
        <div key={group.title}>
          <p className="mb-2 px-2 text-xs font-semibold tracking-wide text-muted-foreground uppercase">{group.title}</p>
          <ul className="grid gap-0.5">
            {group.pages.map((page) => (
              <li key={page.slug}>
                {page.slug === 'introduction' ? (
                  <Link
                    to="/docs"
                    activeOptions={{ exact: true }}
                    className="block rounded-md px-2 py-1.5 text-muted-foreground transition-colors hover:text-foreground"
                    activeProps={{ className: 'bg-muted font-medium text-foreground!' }}
                  >
                    {page.title}
                  </Link>
                ) : (
                  <Link
                    to="/docs/$slug"
                    params={{ slug: page.slug }}
                    className="block rounded-md px-2 py-1.5 text-muted-foreground transition-colors hover:text-foreground"
                    activeProps={{ className: 'bg-muted font-medium text-foreground!' }}
                  >
                    {page.title}
                  </Link>
                )}
              </li>
            ))}
          </ul>
        </div>
      ))}
    </nav>
  )
}
