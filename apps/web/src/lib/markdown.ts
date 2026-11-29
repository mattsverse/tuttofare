import { createMarkdownParser } from 'comark'
import linkify from 'comark/plugins/linkify'
import security from 'comark/plugins/security'
import taskList from 'comark/plugins/task-list'

// Agent output is untrusted: a prompt injection can make the model write anything. Comark's default
// plugins pass raw HTML, `::component` blocks and `{attr=…}` through as live elements, so only plain
// CommonMark/GFM is parsed here, and the security plugin drops unsafe URLs.
export const parseMarkdown = createMarkdownParser({
  registerDefaultPlugins: false,
  plugins: [linkify(), taskList(), security()],
})

type Document = Awaited<ReturnType<typeof parseMarkdown>>
type Parse = Promise<Document> & { status?: 'pending' | 'fulfilled' | 'rejected'; value?: Document; reason?: unknown }

// Finished texts, and the few prefixes of a reply still streaming: its chunks would push the history out.
const finished = { entries: new Map<string, Parse>(), capacity: 500 }
const streamed = { entries: new Map<string, Parse>(), capacity: 16 }

/**
 * Parses through a cache shared by every renderer, so the same text is parsed once. The promise records
 * its outcome the way React's `use` reads it, so a settled parse renders in the same pass instead of
 * suspending, and a message whose text is already parsed lays out at its final height on mount.
 * Streaming documents are shared too: render a copy, since Comark appends its caret into the tree.
 */
export function parsedMarkdown(text: string, { streaming = false }: { streaming?: boolean } = {}): Parse {
  const cache = streaming ? streamed : finished
  const hit = cache.entries.get(text)
  if (hit) {
    // Least recently used goes first.
    cache.entries.delete(text)
    cache.entries.set(text, hit)
    return hit
  }
  const parse: Parse = parseMarkdown(text, { streaming })
  parse.status = 'pending'
  parse.then(
    (value) => {
      parse.status = 'fulfilled'
      parse.value = value
    },
    (error: unknown) => {
      parse.status = 'rejected'
      parse.reason = error
    },
  )
  cache.entries.set(text, parse)
  if (cache.entries.size > cache.capacity) cache.entries.delete(cache.entries.keys().next().value ?? text)
  return parse
}

/**
 * Starts parsing the finished texts a view is about to show, making room for all of them: a history
 * larger than the cache would otherwise evict each parse just before its message renders.
 */
export function warmMarkdown(texts: readonly string[]): Parse[] {
  finished.capacity = Math.max(finished.capacity, texts.length + 500)
  return texts.map((text) => parsedMarkdown(text))
}
