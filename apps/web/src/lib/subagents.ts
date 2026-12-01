import type { Agent } from '@tuttofare/api'
import * as z from 'zod/mini'
import { toolResultTexts } from '@/lib/chat'

/** `spawn_subagent` results carry the new id at the top level or under `details`. */
const zSpawned = z.union([
  z.object({ id: z.string() }),
  z.object({ details: z.object({ id: z.string() }) }),
])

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
  /** A sub-agent's first message when it could not start on the sub-agent model the person set. */
  | { kind: 'model-fallback'; warning: string; body: string }

const ID = '([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})'
const REPORT = new RegExp(`^\\[sub-agent "(.*)" \\(${ID}\\) (finished|failed): (.*)\\]\\n`)
const FROM_SUBAGENT = new RegExp(`^\\[message from sub-agent "(.*)" \\(${ID}\\)\\. Answer with message_subagent\\.\\]\\n`)
const FROM_PARENT = /^\[message from your parent agent "(.*)"\]\n/
const MODEL_FALLBACK = /^\[model fallback: (.*)\]\n/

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
  match = MODEL_FALLBACK.exec(text)
  if (match) {
    const [header, warning] = match
    return { kind: 'model-fallback', warning: warning ?? '', body: text.slice(header.length) }
  }
  return null
}

/** The sub-agent id in a `spawn_subagent` tool result, once it has one. */
export function spawnedId(output: unknown): string | null {
  const spawned = zSpawned.safeParse(output)
  if (spawned.success) return 'details' in spawned.data ? spawned.data.details.id : spawned.data.id
  if (typeof output === 'string') {
    try {
      return spawnedId(JSON.parse(output))
    } catch {
      return null
    }
  }
  for (const text of toolResultTexts(output)) {
    const id = spawnedId(text)
    if (id) return id
  }
  return null
}

export type SubagentPhase = 'working' | 'starting' | 'done' | 'failed' | 'stopped'

/** What a sub-agent is doing, from its task state and its process. */
export function subagentPhase(agent: Agent): SubagentPhase {
  const { status, subtask } = agent
  if (status.state === 'running' && status.busy) return 'working'
  if (subtask?.state === 'failed' || status.state === 'backoff') return 'failed'
  if (subtask?.state === 'working') return status.state === 'stopped' ? 'stopped' : 'starting'
  if (subtask?.state === 'cancelled') return 'stopped'
  return 'done'
}
