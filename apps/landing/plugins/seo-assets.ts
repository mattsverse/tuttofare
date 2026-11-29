import { readdir, readFile } from 'node:fs/promises'
import { createRequire } from 'node:module'
import { Resvg } from '@resvg/resvg-js'
import { createElement, type ReactElement } from 'react'
import satori from 'satori'
import type { Plugin } from 'vite'
import { ogImage } from '../src/seo.ts'
import { site } from '../src/site.ts'
import { renderAvatars } from './avatars.ts'

const require = createRequire(import.meta.url)

/**
 * Files for search engines and link previews, written next to the prerendered pages: the preview
 * card (`og.png`), `apple-touch-icon.png`, `sitemap.xml` and `robots.txt`.
 */
export function seoAssets({ docsDir }: { docsDir: string }): Plugin {
  return {
    name: 'landing:seo-assets',
    apply: 'build',
    async generateBundle() {
      if (this.environment.name !== 'client') return
      const slugs = (await readdir(docsDir))
        .filter((file) => file.endsWith('.md'))
        .map((file) => file.slice(0, -'.md'.length))
        .filter((slug) => slug !== 'introduction')
        .toSorted()
      const pages = ['/', '/docs', ...slugs.map((slug) => `/docs/${slug}`)]
      this.emitFile({ type: 'asset', fileName: 'sitemap.xml', source: sitemap(pages) })
      this.emitFile({ type: 'asset', fileName: 'robots.txt', source: robots() })
      this.emitFile({ type: 'asset', fileName: ogImage.path.slice(1), source: await card() })
      this.emitFile({ type: 'asset', fileName: 'apple-touch-icon.png', source: touchIcon() })
    },
  }
}

export function sitemap(paths: string[]): string {
  const urls = paths.map((page) => `  <url><loc>${new URL(page, site.url).href}</loc></url>`).join('\n')
  return `<?xml version="1.0" encoding="UTF-8"?>\n<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">\n${urls}\n</urlset>\n`
}

export function robots(): string {
  return `User-agent: *\nAllow: /\n\nSitemap: ${new URL('/sitemap.xml', site.url).href}\n`
}

/** The app's mark on a 180×180 square, as iOS wants it (no transparency, its own rounding). */
function touchIcon(): Uint8Array {
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32" width="180" height="180"><rect width="32" height="32" fill="#18181b"/><path d="M8 21h16M10 21a6 6 0 0 1 12 0M16 13v-2" stroke="#fafafa" stroke-width="2" fill="none" stroke-linecap="round"/></svg>`
  return new Resvg(svg).render().asPng()
}

// Satori lays out React elements; this file is plain TypeScript, so they are built without JSX.
function h(type: string, style: Record<string, unknown>, ...children: (ReactElement | string)[]): ReactElement {
  return createElement(type, { style }, ...children)
}
function img(src: string, size: number): ReactElement {
  return createElement('img', { src, width: size, height: size, style: { borderRadius: size } })
}

const colors = {
  background: '#151311',
  card: '#1f1c1a',
  border: '#34302c',
  text: '#f5f2ee',
  muted: '#a39b92',
  brand: '#e8875a',
}

/** Satori reads `data:` images as base64 only; DiceBear's are percent-encoded. */
function base64(uri: string): string {
  const svg = decodeURIComponent(uri.slice(uri.indexOf(',') + 1))
  return `data:image/svg+xml;base64,${Buffer.from(svg).toString('base64')}`
}

async function font(file: string): Promise<Buffer> {
  return readFile(require.resolve(file))
}

/** The 1200×630 link preview: the headline beside the agents sidebar. */
async function card(): Promise<Uint8Array> {
  const avatars = await renderAvatars()
  const agents: [key: string, name: string, status: string, dot: string][] = [
    ['release', 'Release captain', 'Working', '#10b981'],
    ['inbox', 'Inbox triage', 'Running', '#10b981'],
    ['support', 'Support desk', 'Has a question', '#f59e0b'],
    ['research', 'Market research', 'Running', '#10b981'],
    ['digest', 'Nightly digest', 'Next run 07:00', '#78716c'],
  ]
  const mark = `data:image/svg+xml;base64,${Buffer.from(
    `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32"><rect width="32" height="32" rx="8" fill="#f5f2ee"/><path d="M8 21h16M10 21a6 6 0 0 1 12 0M16 13v-2" stroke="#151311" stroke-width="2" fill="none" stroke-linecap="round"/></svg>`,
  ).toString('base64')}`

  const tree = h(
    'div',
    {
      display: 'flex',
      width: '100%',
      height: '100%',
      padding: 72,
      gap: 56,
      color: colors.text,
      fontFamily: 'Inter',
      backgroundColor: colors.background,
      backgroundImage: 'radial-gradient(circle at 18% 0%, rgba(232,135,90,0.28), rgba(21,19,17,0) 55%)',
    },
    h(
      'div',
      { display: 'flex', flexDirection: 'column', width: 640, height: ogImage.height - 2 * 72 },
      h(
        'div',
        { display: 'flex', alignItems: 'center', gap: 16, fontSize: 30, fontWeight: 600 },
        img(mark, 48),
        site.name,
      ),
      h(
        'div',
        // One row per line: satori breaks a coloured span onto its own line otherwise.
        { display: 'flex', flexDirection: 'column', marginTop: 48, fontSize: 60, fontWeight: 600, lineHeight: 1.1, letterSpacing: -2 },
        h('div', { display: 'flex' }, 'Give each agent a'),
        h('div', { display: 'flex' }, 'computer, a schedule'),
        h('div', { display: 'flex', gap: 16 }, 'and', h('span', { color: colors.brand }, 'a memory')),
      ),
      h(
        'div',
        { display: 'flex', marginTop: 'auto', fontSize: 24, color: colors.muted },
        'Self-hosted AI agents · tuttofare.dev',
      ),
    ),
    h(
      'div',
      {
        display: 'flex',
        flexDirection: 'column',
        width: 360,
        flexShrink: 0,
        alignSelf: 'center',
        padding: 20,
        gap: 6,
        borderRadius: 24,
        border: `1px solid ${colors.border}`,
        backgroundColor: colors.card,
        boxShadow: '0 30px 60px rgba(0,0,0,0.45)',
      },
      h('div', { display: 'flex', padding: '4px 10px 12px', fontSize: 18, color: colors.muted }, 'Agents'),
      ...agents.map(([key, name, status, dot], index) =>
        h(
          'div',
          {
            display: 'flex',
            alignItems: 'center',
            gap: 14,
            padding: '12px 10px',
            borderRadius: 14,
            backgroundColor: index === 0 ? '#2b2724' : 'transparent',
          },
          img(base64(avatars[key] ?? ''), 40),
          h(
            'div',
            { display: 'flex', flexDirection: 'column', flex: 1 },
            h('div', { display: 'flex', fontSize: 21, fontWeight: 600 }, name),
            h('div', { display: 'flex', fontSize: 16, color: colors.muted }, status),
          ),
          h('div', { display: 'flex', width: 12, height: 12, borderRadius: 12, backgroundColor: dot }),
        ),
      ),
    ),
  )

  const svg = await satori(tree, {
    width: ogImage.width,
    height: ogImage.height,
    fonts: [
      { name: 'Inter', data: await font('@fontsource/inter/files/inter-latin-400-normal.woff'), weight: 400 },
      { name: 'Inter', data: await font('@fontsource/inter/files/inter-latin-600-normal.woff'), weight: 600 },
    ],
  })
  return new Resvg(svg, { fitTo: { mode: 'width', value: ogImage.width } }).render().asPng()
}
