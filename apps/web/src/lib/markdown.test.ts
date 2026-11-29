import { describe, expect, test } from 'bun:test'
import { parseMarkdown, parsedMarkdown, warmMarkdown } from '@/lib/markdown'

function tags(nodes: unknown[]): string[] {
  return nodes.flatMap((node) => (Array.isArray(node) && typeof node[0] === 'string' ? [node[0], ...tags(node.slice(2))] : []))
}

describe('parseMarkdown', () => {
  test('renders GFM', async () => {
    const { nodes } = await parseMarkdown('# Title\n\n- [x] done\n\n| a |\n|---|\n| 1 |\n\n```ts\nx\n```')
    expect(tags(nodes)).toEqual(expect.arrayContaining(['h1', 'ul', 'li', 'input', 'table', 'pre', 'code']))
  })

  test('keeps raw HTML, components and attributes as text', async () => {
    const { nodes } = await parseMarkdown('<img src=x onerror="alert(1)">\n\n::script\nalert(2)\n::\n\ntext{onclick="alert(3)"}')
    expect(tags(nodes)).toEqual(['p', 'p', 'p'])
  })

  test('drops javascript: links', async () => {
    const { nodes } = await parseMarkdown('[x](javascript:alert(1))')
    expect(JSON.stringify(nodes)).not.toContain('"href":"javascript:')
  })

  test('closes unfinished syntax while streaming', async () => {
    const { nodes } = await parseMarkdown('some **bold and `code', { streaming: true })
    expect(tags(nodes)).toEqual(['p', 'strong', 'code'])
  })
})

describe('parsedMarkdown', () => {
  test('parses a text once and records the result for a synchronous read', async () => {
    const parse = parsedMarkdown('cached **text**')
    expect(parsedMarkdown('cached **text**')).toBe(parse)
    expect(parsedMarkdown('cached **text**', { streaming: true })).not.toBe(parse)
    expect(parse.status).toBe('pending')
    const document = await parse
    expect(parse.status).toBe('fulfilled')
    expect(parse.value).toBe(document)
  })

  test('keeps a warmed history larger than the cache for its messages to render', async () => {
    const texts = Array.from({ length: 800 }, (_, n) => `history message ${n}`)
    const warmed = warmMarkdown(texts)
    await Promise.all(warmed)
    // Rendered in order, as the chat does, each message finds its own settled parse.
    for (const [n, text] of texts.entries()) expect(parsedMarkdown(text)).toBe(warmed[n])
    // A streaming reply's prefixes do not push the history out.
    for (let n = 0; n < 50; n++) void parsedMarkdown(`partial ${n}`, { streaming: true })
    expect(parsedMarkdown(texts[0])).toBe(warmed[0])
  })
})
