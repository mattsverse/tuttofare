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
