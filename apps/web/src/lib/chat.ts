import * as z from 'zod/mini'

const zArgs = z.record(z.string(), z.unknown())
/** A pi tool result: `{content: [{type: 'text', text}, …]}`. */
const zToolResult = z.object({ content: z.array(z.unknown()) })
const zTextPart = z.object({ text: z.string() })

/** The text parts of a pi tool result, or none for any other value. */
export function toolResultTexts(output: unknown): string[] {
  const result = zToolResult.safeParse(output)
  if (!result.success) return []
  return result.data.content.flatMap((part) => zTextPart.safeParse(part).data?.text ?? [])
}

/** A one-line summary of tool arguments, such as a bash command or a file path. */
export function summarizeArgs(args: unknown): string {
  const record = zArgs.safeParse(args)
  if (!record.success) return ''
  for (const key of ['command', 'path', 'file_path', 'pattern', 'url', 'query', 'question']) {
    const value = record.data[key]
    if (typeof value === 'string') return value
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
  if (typeof output === 'number' || typeof output === 'boolean') return String(output)
  if (typeof output !== 'object') return ''
  const texts = toolResultTexts(output)
  if (texts.length > 0) return formatOutput(texts.join('\n'))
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
