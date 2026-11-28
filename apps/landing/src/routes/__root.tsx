import { createRootRoute, HeadContent, Link, Outlet, Scripts } from '@tanstack/react-router'
import type { ReactNode } from 'react'
import { Logo } from '@/components/Logo'
import { NotFound } from '@/components/NotFound'
import { absolute, ogImage } from '@/seo'
import { site } from '@/site'
import css from '@/styles.css?url'

export const Route = createRootRoute({
  head: () => ({
    meta: [
      { charSet: 'utf-8' },
      { name: 'viewport', content: 'width=device-width, initial-scale=1' },
      { title: `${site.name}: ${site.tagline}` },
      { name: 'description', content: site.description },
      { name: 'theme-color', content: '#18181b' },
      // Shared by every page; each route adds its own title, description and URL (src/seo.ts).
      { property: 'og:site_name', content: site.name },
      { property: 'og:locale', content: 'en_US' },
      { property: 'og:image', content: absolute(ogImage.path) },
      { property: 'og:image:width', content: String(ogImage.width) },
      { property: 'og:image:height', content: String(ogImage.height) },
      { property: 'og:image:alt', content: ogImage.alt },
      { name: 'twitter:card', content: 'summary_large_image' },
      { name: 'twitter:image', content: absolute(ogImage.path) },
      { name: 'twitter:image:alt', content: ogImage.alt },
    ],
    links: [
      { rel: 'stylesheet', href: css },
      { rel: 'icon', type: 'image/svg+xml', href: '/favicon.svg' },
      { rel: 'apple-touch-icon', href: '/apple-touch-icon.png' },
      { rel: 'sitemap', type: 'application/xml', href: '/sitemap.xml' },
    ],
  }),
  component: RootLayout,
  notFoundComponent: NotFound,
})

function RootLayout() {
  return (
    <Document>
      <SiteHeader />
      <Outlet />
      <SiteFooter />
    </Document>
  )
}

function Document({ children }: { children: ReactNode }) {
  return (
    <html lang="en">
      <head>
        <HeadContent />
      </head>
      <body className="flex min-h-dvh flex-col">
        {children}
        <Scripts />
      </body>
    </html>
  )
}

function SiteHeader() {
  return (
    <header className="sticky top-0 z-40 border-b border-transparent bg-background/80 backdrop-blur-md supports-[backdrop-filter]:bg-background/70">
      <div className="mx-auto flex h-16 max-w-6xl items-center gap-6 px-4 sm:px-6">
        <Link to="/" className="flex items-center gap-2 font-semibold tracking-tight">
          <Logo className="size-7" />
          {site.name}
        </Link>
        <nav className="ml-auto flex items-center gap-1 text-sm text-muted-foreground">
          <Link
            to="/"
            hash="features"
            className="hidden rounded-md px-3 py-2 transition-colors hover:text-foreground sm:block"
          >
            Features
          </Link>
          <Link
            to="/docs"
            className="rounded-md px-3 py-2 transition-colors hover:text-foreground"
            activeProps={{ className: 'text-foreground' }}
          >
            Docs
          </Link>
          <a
            href={site.repo}
            className="ml-2 inline-flex h-9 items-center gap-2 rounded-lg border bg-card px-3 font-medium text-foreground shadow-xs transition-colors hover:bg-muted"
          >
            <GitHubMark className="size-4" />
            GitHub
          </a>
        </nav>
      </div>
    </header>
  )
}

function SiteFooter() {
  return (
    <footer className="mt-auto border-t">
      <div className="mx-auto flex max-w-6xl flex-col gap-4 px-4 py-10 text-sm text-muted-foreground sm:flex-row sm:items-center sm:px-6">
        <div className="flex items-center gap-2">
          <Logo className="size-5" />
          <span className="font-medium text-foreground">{site.name}</span>
        </div>
        <nav className="flex gap-5 sm:ml-auto">
          <Link to="/docs" className="hover:text-foreground">
            Docs
          </Link>
          <Link to="/docs/$slug" params={{ slug: 'docker' }} className="hover:text-foreground">
            Docker
          </Link>
          <a href={site.repo} className="hover:text-foreground">
            Source
          </a>
        </nav>
      </div>
    </footer>
  )
}

function GitHubMark({ className }: { className?: string }) {
  return (
    <svg viewBox="0 0 16 16" fill="currentColor" aria-hidden className={className}>
      <path d="M8 0C3.58 0 0 3.58 0 8c0 3.54 2.29 6.53 5.47 7.59.4.07.55-.17.55-.38 0-.19-.01-.82-.01-1.49-2.01.37-2.53-.49-2.69-.94-.09-.23-.48-.94-.82-1.13-.28-.15-.68-.52-.01-.53.63-.01 1.08.58 1.23.82.72 1.21 1.87.87 2.33.66.07-.52.28-.87.51-1.07-1.78-.2-3.64-.89-3.64-3.95 0-.87.31-1.59.82-2.15-.08-.2-.36-1.02.08-2.12 0 0 .67-.21 2.2.82.64-.18 1.32-.27 2-.27.68 0 1.36.09 2 .27 1.53-1.04 2.2-.82 2.2-.82.44 1.1.16 1.92.08 2.12.51.56.82 1.27.82 2.15 0 3.07-1.87 3.75-3.65 3.95.29.25.54.73.54 1.48 0 1.07-.01 1.93-.01 2.2 0 .21.15.46.55.38A8.013 8.013 0 0 0 16 8c0-4.42-3.58-8-8-8Z" />
    </svg>
  )
}
