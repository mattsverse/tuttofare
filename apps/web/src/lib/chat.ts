/** A one-line summary of tool arguments, such as a bash command or a file path. */
export function summarizeArgs(args: unknown): string {
  if (!args || typeof args !== 'object') return ''
  const record = args as Record<string, unknown>
  for (const key of ['command', 'path', 'file_path', 'pattern', 'url', 'query', 'question']) {
    if (typeof record[key] === 'string') return record[key]
  }
  const json = JSON.stringify(args)
  return json.length > 120 ? `${json.slice(0, 117)}…` : json
}

/**
 * A tool's output as readable text. Text is kept as is, or indented when it is JSON. A pi tool
 * result (`{content: [{type: 'text', text}]}`) shows its text; other values are shown as JSON.
 */
export function formatOutput(output: unknown): string {
  if (output === undefined || output === null) return ''
  if (typeof output === 'string') return prettyJson(output) ?? output
  if (typeof output !== 'object') return String(output)
  const content = (output as { content?: unknown }).content
  if (Array.isArray(content)) {
    const texts = content.flatMap((part: unknown) =>
      part && typeof part === 'object' && typeof (part as { text?: unknown }).text === 'string'
        ? [(part as { text: string }).text]
        : [],
    )
    if (texts.length > 0) return formatOutput(texts.join('\n'))
  }
  return JSON.stringify(output, null, 2)
}

function prettyJson(text: string): string | null {
  const trimmed = text.trim()
  if (!trimmed.startsWith('{') && !trimmed.startsWith('[')) return null
  try {
    return JSON.stringify(JSON.parse(trimmed), null, 2)
  } catch {
    return null
  }
}
