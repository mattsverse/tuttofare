import type { Agent } from '@tuttofare/api'
import * as z from 'zod/mini'
import { agentActivity } from './agent-activity'

/** Something an agent needs from a person: an answer, a look at its failure, or reading its result. */
export interface AttentionItem {
  /** Changes when the thing does (a new question, a new result), so a skipped item that changes comes back. */
  key: string
  agent: Agent
  kind: 'question' | 'failed' | 'done'
}

const order = { question: 0, failed: 1, done: 2 }

/**
 * What needs the person, most blocking first: a question stops its agent, a failure keeps it from
 * working, a result only waits to be read. Oldest first within each. Sub-agents ask the person
 * too; their results and failures go to their parent.
 */
export function attentionItems(agents: Agent[], seen: Record<string, number>, subagents: Agent[] = []): AttentionItem[] {
  const items: AttentionItem[] = subagents.flatMap((child) => {
    const question = child.status.pending_input[0]
    return question ? [{ key: `q:${question.id}`, agent: child, kind: 'question' as const }] : []
  })
  for (const agent of agents) {
    const activity = agentActivity(agent.status, seen[agent.id])
    const question = agent.status.pending_input[0]
    if (activity === 'needs-input' && question) items.push({ key: `q:${question.id}`, agent, kind: 'question' })
    else if (activity === 'failed') items.push({ key: `f:${agent.id}:${agent.status.restarts}`, agent, kind: 'failed' })
    else if (activity === 'done') items.push({ key: `d:${agent.id}:${agent.status.settled_at}`, agent, kind: 'done' })
  }
  return items.toSorted(
    (a, b) => order[a.kind] - order[b.kind] || (a.agent.status.settled_at ?? 0) - (b.agent.status.settled_at ?? 0),
  )
}

const zAssistantMessage = z.object({
  role: z.literal('assistant'),
  content: z.array(z.object({ type: z.string(), text: z.optional(z.string()) })),
  stopReason: z.optional(z.string()),
  errorMessage: z.optional(z.string()),
})

/** What the agent last said, or why its last turn failed. */
export interface Reply {
  text: string
  failed: boolean
}

/**
 * The text of the agent's last reply in a pi conversation (`listMessages`), if it has one. A last
 * turn that ended in a model error reports the error instead: its reply has no text.
 */
export function latestReply(messages: readonly unknown[]): Reply | undefined {
  let latest = true
  for (let index = messages.length - 1; index >= 0; index -= 1) {
    const message = zAssistantMessage.safeParse(messages[index])
    if (!message.success) continue
    if (latest && message.data.stopReason === 'error' && message.data.errorMessage) {
      return { text: message.data.errorMessage, failed: true }
    }
    latest = false
    const text = message.data.content
      .flatMap((block) => (block.type === 'text' && block.text ? [block.text] : []))
      .join('\n\n')
      .trim()
    if (text) return { text, failed: false }
  }
  return undefined
}
