import { describe, expect, test } from 'bun:test'
import { robots, sitemap } from './seo-assets.ts'

describe('sitemap', () => {
  test('lists each page once, as absolute URLs on the public site', () => {
    const xml = sitemap(['/', '/docs', '/docs/docker'])
    expect(xml).toStartWith('<?xml version="1.0" encoding="UTF-8"?>')
    expect(xml.match(/<loc>[^<]*<\/loc>/g)).toEqual([
      '<loc>https://tuttofare.dev/</loc>',
      '<loc>https://tuttofare.dev/docs</loc>',
      '<loc>https://tuttofare.dev/docs/docker</loc>',
    ])
  })
})

describe('robots', () => {
  test('allows everything and points at the sitemap', () => {
    expect(robots()).toBe('User-agent: *\nAllow: /\n\nSitemap: https://tuttofare.dev/sitemap.xml\n')
  })
})
