import { MarkdownDocument } from '@comark/react'
import type { ElementNode, MarkdownDocument as Document } from 'comark'
import { Suspense, use, useDeferredValue, useMemo } from 'react'
import { parsedMarkdown } from '@/lib/markdown'
import { cn } from '@/lib/utils'

const components = { a: Link, img: Image }
// One object: Comark re-appends its caret into the tree whenever this prop changes identity.
const caret = { class: 'markdown-caret' }

/**
 * Renders agent Markdown. While `streaming`, unfinished syntax (an open fence, a half-written `**`) is
 * closed for display and a caret follows the last character.
 */
export function Markdown({ text, streaming = false, className }: { text: string; streaming?: boolean; className?: string }) {
  const document = useMemo(() => parsedMarkdown(text, { streaming }), [text, streaming])
  // Keep showing the previous parse while the next chunk's parse resolves, instead of suspending.
  const shown = useDeferredValue(document)
  return (
    <Suspense fallback={<div className={cn('markdown whitespace-pre-wrap', className)}>{text}</div>}>
      <Rendered document={shown} streaming={streaming} className={className} />
    </Suspense>
  )
}

function Rendered({ document, streaming, className }: { document: Promise<Document>; streaming: boolean; className?: string }) {
  const parsed = use(document)
  // The parse is cached and Comark appends the streaming caret into the tree it renders.
  const value = useMemo(() => (streaming ? structuredClone(parsed) : parsed), [parsed, streaming])
  return (
    <MarkdownDocument
      value={value}
      components={components}
      streaming={streaming}
      caret={streaming && caret}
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
