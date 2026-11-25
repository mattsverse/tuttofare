/**
 * Messages between an agent and its sub-agents arrive in pi's conversation as user messages with a
 * one-line header (written by `apps/server/src/agents/subagents.rs`). These read them back, so the
 * chat can show who sent them instead of a message from the person.
 */
export type SubagentNote =
  /** A sub-agent's report, in its parent's conversation. */
  | { kind: 'report'; name: string; id: string; outcome: 'finished' | 'failed'; task: string; body: string }
  /** A sub-agent's question or news, in its parent's conversation. */
  | { kind: 'from-subagent'; name: string; id: string; body: string }
  /** A message from the parent, in the sub-agent's conversation. */
  | { kind: 'from-parent'; name: string; body: string }

const ID = '([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})'
const REPORT = new RegExp(`^\\[sub-agent "(.*)" \\(${ID}\\) (finished|failed): (.*)\\]\\n`)
const FROM_SUBAGENT = new RegExp(`^\\[message from sub-agent "(.*)" \\(${ID}\\)\\. Answer with message_subagent\\.\\]\\n`)
const FROM_PARENT = /^\[message from your parent agent "(.*)"\]\n/

export function parseSubagentNote(text: string): SubagentNote | null {
  let match = REPORT.exec(text)
  if (match) {
    const [header, name, id, outcome, task] = match
    return {
      kind: 'report',
      name: name ?? '',
      id: id ?? '',
      outcome: outcome === 'failed' ? 'failed' : 'finished',
      task: task ?? '',
      body: text.slice(header.length),
    }
  }
  match = FROM_SUBAGENT.exec(text)
  if (match) {
    const [header, name, id] = match
    return { kind: 'from-subagent', name: name ?? '', id: id ?? '', body: text.slice(header.length) }
  }
  match = FROM_PARENT.exec(text)
  if (match) {
    const [header, name] = match
    return { kind: 'from-parent', name: name ?? '', body: text.slice(header.length) }
  }
  return null
}

/** The sub-agent id in a `spawn_subagent` tool result, once it has one. */
export function spawnedId(output: unknown): string | null {
  const details = output && typeof output === 'object' ? (output as { details?: unknown }).details : undefined
  const candidates = [details, output]
  for (const candidate of candidates) {
    if (candidate && typeof candidate === 'object' && typeof (candidate as { id?: unknown }).id === 'string') {
      return (candidate as { id: string }).id
    }
  }
  if (typeof output === 'string') {
    try {
      return spawnedId(JSON.parse(output))
    } catch {
      return null
    }
  }
  const content = output && typeof output === 'object' ? (output as { content?: unknown }).content : undefined
  if (Array.isArray(content)) {
    for (const part of content) {
      const text = part && typeof part === 'object' ? (part as { text?: unknown }).text : undefined
      if (typeof text === 'string') {
        const id = spawnedId(text)
        if (id) return id
      }
    }
  }
  return null
}
