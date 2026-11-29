import { expect, test } from 'bun:test'
import { renderToString } from 'react-dom/server'
import { Markdown } from '@/components/Markdown'
import { parsedMarkdown } from '@/lib/markdown'

test('a streaming reply shown again keeps a single caret', async () => {
  const text = 'Writing **the report** now'
  // Parsed once and shared: every mount below renders the same cached document.
  await parsedMarkdown(text, { streaming: true })
  for (let mount = 0; mount < 3; mount++) {
    expect(renderToString(<Markdown text={text} streaming />).match(/markdown-caret/g)).toHaveLength(1)
  }
})
