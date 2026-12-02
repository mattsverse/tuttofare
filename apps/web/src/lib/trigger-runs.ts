/**
 * A trigger reaches its agent as a user message. It isn't the person speaking, so the chat folds
 * it, and everything the agent did in response, into a single run.
 *
 * The server says which messages came from a trigger (`apps/server/src/agents/agui.rs`): under
 * {@link TRIGGER_KEY} in a snapshot's message metadata, or, while a message streams live, in a
 * `CUSTOM` event of that name sent right after it.
 */
import type { TriggerKind } from '@tuttofare/api'
import { zTriggerKind } from '@tuttofare/api/zod'
import * as z from 'zod/mini'
import type { UIMessage } from '@tanstack/ai/client'
import { parseSubagentNote } from '@/lib/subagents'

export const TRIGGER_KEY = 'tuttofare:trigger'

export type { TriggerKind }

/** Which trigger sent a message, as the server describes it. */
export interface FiredTrigger {
  kind: TriggerKind
  name: string
  /** When it fired; null when the server couldn't tell. */
  at: Date | null
}

export type ChatItem =
  | { kind: 'message'; message: UIMessage }
  | {
      kind: 'run'
      fired: FiredTrigger
      /** The message that delivered the trigger. */
      trigger: UIMessage
      /** The trigger's message, followed by any webhook body or watch result. */
      prompt: string
      /** What followed, up to the person's next message or the next trigger. */
      messages: UIMessage[]
      /** The agent wrote no text, only thought, called tools or stayed silent. */
      quiet: boolean
    }

const zFiredTrigger = z.object({
  kind: zTriggerKind,
  name: z.string(),
  // Epoch milliseconds; anything else reads as unknown.
  at: z.catch(z.nullish(z.number()), null),
})
const zTriggerEvent = z.object({ messageId: z.string(), trigger: z.unknown() })

/** A trigger as the server sends it, or null for anything else. */
export function readFiredTrigger(value: unknown): FiredTrigger | null {
  const parsed = zFiredTrigger.safeParse(value)
  if (!parsed.success) return null
  const { kind, name, at } = parsed.data
  return { kind, name, at: at == null ? null : new Date(at) }
}

/** The `messageId` and trigger in a live `tuttofare:trigger` event. */
export function readTriggerEvent(value: unknown): { messageId: string; fired: FiredTrigger } | null {
  const parsed = zTriggerEvent.safeParse(value)
  const fired = parsed.success ? readFiredTrigger(parsed.data.trigger) : null
  return parsed.success && fired ? { messageId: parsed.data.messageId, fired } : null
}

/** The single text part of a user message, which is how notes arrive. */
function noteText(message: UIMessage): string | null {
  const [part, ...rest] = message.parts
  return message.role === 'user' && rest.length === 0 && part?.type === 'text' ? part.content : null
}

function hasText(message: UIMessage): boolean {
  return message.role === 'assistant' && message.parts.some((part) => part.type === 'text' && part.content.trim() !== '')
}

type Run = Extract<ChatItem, { kind: 'run' }>

/**
 * Groups `messages` into runs. `live` holds triggers announced by events for messages that have
 * no metadata yet.
 *
 * `previous`, the items of an earlier call, lets the result keep their identity: an item whose
 * messages are the same objects as before comes back as the same item. While a reply streams, only
 * the item it belongs to is new, so what renders the others can skip them. It is only a hint: any
 * `previous` gives the same items.
 */
export function groupRuns(
  messages: readonly UIMessage[],
  live: ReadonlyMap<string, FiredTrigger> = new Map(),
  previous: readonly ChatItem[] = [],
): readonly ChatItem[] {
  const items: ChatItem[] = []
  let run: Run | null = null
  for (const message of messages) {
    const text = noteText(message)
    const fired = text === null ? null : (readFiredTrigger(message.metadata?.[TRIGGER_KEY]) ?? live.get(message.id) ?? null)
    if (fired && text !== null) {
      // The header is the message's first line.
      const newline = text.indexOf('\n')
      run = { kind: 'run', fired, trigger: message, prompt: newline === -1 ? '' : text.slice(newline + 1), messages: [], quiet: true }
      items.push(run)
      continue
    }
    // The person speaking ends the run; sub-agent reports belong to the work it started.
    if (run && message.role === 'user' && !(text !== null && parseSubagentNote(text))) run = null
    if (run) {
      run.messages.push(message)
      if (hasText(message)) run.quiet = false
    } else {
      items.push({ kind: 'message', message })
    }
  }
  return reuse(items, previous)
}

/** `items`, with each one that equals an item of `previous` replaced by it, or `previous` itself. */
function reuse(items: ChatItem[], previous: readonly ChatItem[]): readonly ChatItem[] {
  if (previous.length === 0) return items
  const earlier = new Map(previous.map((item) => [keyOf(item), item]))
  let same = items.length === previous.length
  const reused = items.map((item, index) => {
    const before = earlier.get(keyOf(item))
    const kept = before && sameItem(before, item) ? before : item
    if (kept !== previous[index]) same = false
    return kept
  })
  // Nothing changed: the list itself stays the same too.
  return same ? previous : reused
}

function keyOf(item: ChatItem): string {
  return item.kind === 'run' ? `run:${item.trigger.id}` : item.message.id
}

function sameItem(a: ChatItem, b: ChatItem): boolean {
  if (a.kind === 'message') return b.kind === 'message' && a.message === b.message
  if (b.kind === 'message') return false
  return (
    a.trigger === b.trigger &&
    a.prompt === b.prompt &&
    sameFired(a.fired, b.fired) &&
    a.messages.length === b.messages.length &&
    a.messages.every((message, index) => message === b.messages[index])
  )
}

function sameFired(a: FiredTrigger, b: FiredTrigger): boolean {
  return a.kind === b.kind && a.name === b.name && a.at?.getTime() === b.at?.getTime()
}
