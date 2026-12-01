// The server streams each agent's conversation as AG-UI events (apps/server/src/agents/agui.rs).
// These helpers adapt that stream to this TanStack AI client: drop the echo of messages this tab
// sent, and bind interrupts so `useChat` can resolve them. Neither is part of AG-UI itself.

import type { InputRequest } from '@tuttofare/api'
import type { StreamChunk } from '@tanstack/ai/client'
import { EventType, withInterruptBinding } from '@tanstack/ai/client'
import { zInputRequest } from '@tuttofare/api/zod'
import * as z from 'zod/mini'

/** Interrupts carry the agent's question here, so the page can render the right form. */
export const INPUT_REQUEST_KEY = 'tuttofare:inputRequest'

/** The answer to one question of a form: like the answer to a typed question on its own. */
export const zFormAnswer = z.object({
  value: z.optional(z.string()),
  confirmed: z.optional(z.boolean()),
  selected: z.optional(z.array(z.string())),
  note: z.optional(z.string()),
})
export type FormAnswer = z.infer<typeof zFormAnswer>

/** What an answer to an interrupt carries; `answerInput` takes the same fields. */
export const zInputPayload = z.union([
  z.object({ value: z.string(), note: z.optional(z.string()), fields: z.optional(z.record(z.string(), z.string())) }),
  z.object({ confirmed: z.boolean(), note: z.optional(z.string()) }),
  z.object({ selected: z.array(z.string()), note: z.optional(z.string()) }),
  // A form: one answer per question, in order.
  z.object({ answers: z.array(zFormAnswer) }),
])
export type InputPayload = z.infer<typeof zInputPayload>

export function inputRequestOf(interrupt: { metadata?: Record<string, unknown> }): InputRequest | undefined {
  return zInputRequest.safeParse(interrupt.metadata?.[INPUT_REQUEST_KEY]).data
}

/** Per-connection state for {@link adaptChunk}. */
export interface ChunkContext {
  /** Ids of user messages this tab sent; it shows them already. */
  sent: Set<string>
  /** Counts interrupt batches; TanStack wants one generation number per batch. */
  batches: number
  /** Runs this tab saw start or pause on a question, and not end. */
  following: Set<string>
}

export function chunkContext(): ChunkContext {
  return { sent: new Set(), batches: 0, following: new Set() }
}

/**
 * Ends every run the tab follows, for when it reads the conversation again from the start: the
 * server no longer has what it missed (410), which may have ended those runs or their questions.
 */
export function endFollowedRuns(context: ChunkContext, threadId: string): StreamChunk[] {
  const ended: StreamChunk[] = [...context.following].map((runId) => ({
    type: EventType.RUN_FINISHED,
    threadId,
    runId,
    outcome: { type: 'success' },
    timestamp: Date.now(),
  }))
  context.following.clear()
  return ended
}

/** The chunk as this client should see it, or `null` to drop it. */
export function adaptChunk(chunk: StreamChunk, context: ChunkContext): StreamChunk | null {
  if (chunk.type === EventType.RUN_STARTED) context.following.add(chunk.runId)
  if (chunk.type === EventType.RUN_FINISHED) {
    if (chunk.outcome?.type === 'interrupt') context.following.add(chunk.runId)
    else context.following.delete(chunk.runId)
  }
  switch (chunk.type) {
    case EventType.TEXT_MESSAGE_START:
    case EventType.TEXT_MESSAGE_CONTENT:
      return context.sent.has(chunk.messageId) ? null : chunk
    case EventType.TEXT_MESSAGE_END:
      return context.sent.delete(chunk.messageId) ? null : chunk
    case EventType.RUN_FINISHED: {
      if (chunk.outcome?.type !== 'interrupt') return chunk
      const generation = context.batches++
      const interrupts = chunk.outcome.interrupts.map((interrupt) =>
        withInterruptBinding(interrupt, {
          v: 1,
          kind: 'generic',
          interruptId: interrupt.id,
          interruptedRunId: chunk.runId,
          generation,
        }),
      )
      return { ...chunk, outcome: { type: 'interrupt', interrupts } }
    }
    default:
      return chunk
  }
}
