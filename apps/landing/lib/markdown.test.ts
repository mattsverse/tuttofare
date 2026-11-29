import { beforeAll, describe, expect, test } from 'bun:test'
import type { Highlighter } from 'shiki'
import { highlighter as shared, render } from './markdown.ts'

let highlighter: Highlighter

beforeAll(async () => {
  highlighter = await shared()
})

describe('render', () => {
  test('anchors level 2 and 3 headings and lists them as the outline', () => {
    const doc = render('## Docker Compose\n\n### The `secret` key\n\n#### Too deep', highlighter)
    expect(doc.headings).toEqual([
      { id: 'docker-compose', text: 'Docker Compose', depth: 2 },
      { id: 'the-secret-key', text: 'The secret key', depth: 3 },
    ])
    expect(doc.html).toContain('<h2 id="docker-compose">')
  })

  test('turns GitHub-style alerts into callouts and keeps plain quotes', () => {
    const doc = render('> [!WARNING]\n> Back up **secret.key**.\n\n> Just a quote.', highlighter)
    expect(doc.html).toContain('<aside class="callout callout-warning"><p class="callout-title">Warning</p>')
    expect(doc.html).toContain('<strong>secret.key</strong>')
    expect(doc.html).toContain('<blockquote>')
  })

  test('highlights known languages and labels them', () => {
    const doc = render('```sh\ndocker compose up -d\n```\n\n```made-up\nplain\n```', highlighter)
    expect(doc.html).toContain('<span class="code-lang">sh</span>')
    expect(doc.html).toContain('--shiki-dark')
    expect(doc.html.match(/code-lang/g)).toHaveLength(1)
  })
})
