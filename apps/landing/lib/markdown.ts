import { Marked, type Tokens } from 'marked'
import { createHighlighter, type Highlighter } from 'shiki'

/** A rendered page: its HTML and the outline of its level 2 and 3 headings. */
export interface Rendered {
  html: string
  headings: { id: string; text: string; depth: number }[]
}

const LANGS = ['sh', 'bash', 'yaml', 'dockerfile', 'json', 'ini', 'nginx', 'toml', 'text']

let shared: Promise<Highlighter> | undefined

/** One Shiki highlighter for the whole build. */
export function highlighter(): Promise<Highlighter> {
  shared ??= createHighlighter({ themes: ['github-light', 'github-dark'], langs: LANGS })
  return shared
}

/**
 * Markdown to HTML, at build time (content-collections.ts): GitHub-style callouts (`> [!NOTE]`),
 * heading anchors, and Shiki highlighting with light and dark colors as CSS variables. Neither
 * Marked nor Shiki reaches the browser.
 */
export function render(markdown: string, shiki: Highlighter): Rendered {
  const headings: Rendered['headings'] = []
  const marked = new Marked({
    gfm: true,
    renderer: {
      heading({ tokens, depth, text }: Tokens.Heading) {
        const id = slug(text)
        if (depth === 2 || depth === 3) headings.push({ id, text: plain(text), depth })
        const inner = this.parser.parseInline(tokens)
        return `<h${depth} id="${id}"><a class="anchor" href="#${id}" aria-hidden="true" tabindex="-1">#</a>${inner}</h${depth}>\n`
      },
      code({ text, lang }: Tokens.Code) {
        const language = lang && LANGS.includes(lang) ? lang : 'text'
        const html = shiki.codeToHtml(text, {
          lang: language,
          themes: { light: 'github-light', dark: 'github-dark' },
          defaultColor: false,
        })
        const label = language === 'text' ? '' : `<span class="code-lang">${language}</span>`
        return `<div class="code-block">${label}${html}</div>\n`
      },
      blockquote({ tokens }: Tokens.Blockquote) {
        const first = tokens[0]
        const match = first?.type === 'paragraph' ? /^\[!(NOTE|TIP|WARNING|IMPORTANT)\]\s*/.exec(first.raw) : null
        if (!match || first?.type !== 'paragraph') return `<blockquote>${this.parser.parse(tokens)}</blockquote>\n`
        const kind = match[1].toLowerCase()
        const rest = first.raw.slice(match[0].length)
        const content = this.parser.parse([...new Marked({ gfm: true }).lexer(rest), ...tokens.slice(1)])
        const title = kind.charAt(0).toUpperCase() + kind.slice(1)
        return `<aside class="callout callout-${kind}"><p class="callout-title">${title}</p>${content}</aside>\n`
      },
    },
  })
  const html = marked.parse(markdown, { async: false })
  return { html, headings }
}

function plain(text: string): string {
  return text.replace(/`([^`]*)`/g, '$1').replace(/\[([^\]]*)\]\([^)]*\)/g, '$1').replace(/[*_]/g, '')
}

function slug(text: string): string {
  return plain(text)
    .toLowerCase()
    .replace(/[^a-z0-9\s-]/g, '')
    .trim()
    .replace(/\s+/g, '-')
}
