import { MarkdownDocument } from '@comark/react'
import { type ElementNode, type MarkdownDocument as Document, createMarkdownParser } from 'comark'
import linkify from 'comark/plugins/linkify'
import security from 'comark/plugins/security'
import taskList from 'comark/plugins/task-list'
import { Suspense, use, useDeferredValue, useMemo } from 'react'
import { cn } from '@/lib/utils'

// Agent output is untrusted: a prompt injection can make the model write anything. Comark's default
// plugins pass raw HTML, `::component` blocks and `{attr=…}` through as live elements, so only plain
// CommonMark/GFM is parsed here, and the security plugin drops unsafe URLs.
export const parseMarkdown = createMarkdownParser({
  registerDefaultPlugins: false,
  plugins: [linkify(), taskList(), security()],
})

const components = { a: Link, img: Image }

/**
 * Renders agent Markdown. While `streaming`, unfinished syntax (an open fence, a half-written `**`) is
 * closed for display and a caret follows the last character.
 */
export function Markdown({ text, streaming = false, className }: { text: string; streaming?: boolean; className?: string }) {
  const document = useMemo(() => parseMarkdown(text, { streaming }), [text, streaming])
  // Keep showing the previous parse while the next chunk's parse resolves, instead of suspending.
  const shown = useDeferredValue(document)
  return (
    <Suspense fallback={<div className={cn('markdown whitespace-pre-wrap', className)}>{text}</div>}>
      <Rendered document={shown} streaming={streaming} className={className} />
    </Suspense>
  )
}

function Rendered({ document, streaming, className }: { document: Promise<Document>; streaming: boolean; className?: string }) {
  return (
    <MarkdownDocument
      value={use(document)}
      components={components}
      streaming={streaming}
      caret={streaming && { class: 'markdown-caret' }}
      className={cn('markdown', className)}
    />
  )
}

function Link({ __node: _node, ...props }: React.ComponentProps<'a'> & { __node?: ElementNode }) {
  return <a {...props} target="_blank" rel="noopener noreferrer" />
}

// Remote images are not loaded: a URL the model was tricked into writing would leak data to its host.
function Image({ src, alt }: { src?: string; alt?: string; __node?: ElementNode }) {
  if (!src) return null
  return (
    <a href={src} target="_blank" rel="noopener noreferrer">
      {alt || src}
    </a>
  )
}
