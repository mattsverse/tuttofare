import { describe, expect, test } from 'bun:test'
import type { Node } from 'comark'
import { parseMarkdown } from '@/components/Markdown'

function tags(nodes: Node[]): string[] {
  return nodes.flatMap((node) => (Array.isArray(node) && typeof node[0] === 'string' ? [node[0], ...tags(node.slice(2) as Node[])] : []))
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
