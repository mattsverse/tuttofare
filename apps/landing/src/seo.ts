import { site } from './site.ts'

/** The preview image every page shares (plugins/seo-assets.ts draws it at build time). */
export const ogImage = { path: '/og.png', width: 1200, height: 630, alt: `${site.name}: ${site.tagline}` } as const

/** An absolute URL on the public site. */
export function absolute(path: string): string {
  return new URL(path, site.url).href
}

/**
 * A page's title, description, canonical URL and the Open Graph and Twitter tags that repeat them.
 * The site-wide tags (image, site name, card type) are in the root route.
 */
export function pageHead({
  title,
  description,
  path,
  type = 'article',
  noindex = false,
}: {
  title: string
  description: string
  path: string
  type?: 'website' | 'article'
  noindex?: boolean
}) {
  const url = absolute(path)
  return {
    meta: [
      { title },
      { name: 'description', content: description },
      { property: 'og:type', content: type },
      { property: 'og:url', content: url },
      { property: 'og:title', content: title },
      { property: 'og:description', content: description },
      { name: 'twitter:title', content: title },
      { name: 'twitter:description', content: description },
      ...(noindex ? [{ name: 'robots', content: 'noindex' }] : []),
    ],
    links: noindex ? [] : [{ rel: 'canonical', href: url }],
  }
}
