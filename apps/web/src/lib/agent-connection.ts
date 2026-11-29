import { abortAgent, answerInput, isProblem, problemMessage, sendMessage } from '@tuttofare/api'
import type { StreamChunk, UIMessage } from '@tanstack/ai/client'
import type { SubscribeConnectionAdapter } from '@tanstack/ai-react'
import { adaptChunk, chunkContext, zInputPayload } from './agui'

/** A push queue read as an async iterable, ended by `close`. */
class ChunkQueue implements AsyncIterable<StreamChunk> {
  private items: StreamChunk[] = []
  private waiting: ((result: IteratorResult<StreamChunk>) => void) | null = null
  private closed = false

  push(chunk: StreamChunk) {
    if (this.closed) return
    if (this.waiting) {
      const resolve = this.waiting
      this.waiting = null
      resolve({ value: chunk, done: false })
    } else {
      this.items.push(chunk)
    }
  }

  close() {
    this.closed = true
    this.waiting?.({ value: undefined, done: true })
    this.waiting = null
  }

  [Symbol.asyncIterator](): AsyncIterator<StreamChunk> {
    return {
      next: () => {
        const item = this.items.shift()
        if (item) return Promise.resolve({ value: item, done: false })
        if (this.closed) return Promise.resolve({ value: undefined, done: true })
        return new Promise((resolve) => (this.waiting = resolve))
      },
    }
  }
}

/**
 * Whether answering a question failed. An answer to a question that was answered elsewhere or
 * expired did what was wanted: the agent has moved on. Any other refusal, such as someone else
 * having control of the computer, leaves the question open.
 */
export function answerFailed(error: unknown): boolean {
  if (error == null) return false
  return !(isProblem(error) && error.code === 'input_not_pending')
}

function userText(message: UIMessage | undefined): string {
  if (!message || message.role !== 'user') return ''
  return message.parts.map((part) => (part.type === 'text' ? part.content : '')).join('')
}

/**
 * A TanStack AI connection to one agent. The server already speaks AG-UI, so events pass through
 * `adaptChunk`; sends become `sendMessage` and interrupt answers `answerInput`, both carrying the
 * run id the client waits on.
 */
export function agentConnection(agentId: string): SubscribeConnectionAdapter {
  const context = chunkContext()

  return {
    subscribe(signal) {
      const chunks = new ChunkQueue()
      const source = new EventSource(`/api/v1/agents/${encodeURIComponent(agentId)}/events`)
      source.addEventListener('message', (message) => {
        // The server's AG-UI stream (apps/server/src/agents/agui.rs), trusted to match the protocol.
        // oxlint-disable-next-line typescript/no-unsafe-type-assertion
        const chunk = adaptChunk(JSON.parse(message.data) as StreamChunk, context)
        if (chunk) chunks.push(chunk)
      })
      const stop = () => {
        source.close()
        chunks.close()
      }
      if (signal?.aborted) stop()
      signal?.addEventListener('abort', stop)
      return chunks
    },

    async send(messages, _data, _signal, run) {
      if (run.resume?.length) {
        // One at a time: each answer claims and may release the same run id on the server.
        for (const item of run.resume) {
          // The answer forms resolve interrupts with a value or a confirmation; cancelling sends neither.
          const payload = item.status === 'resolved' ? zInputPayload.parse(item.payload) : {}
          // react-doctor-disable-next-line react-doctor/async-await-in-loop
          const { error } = await answerInput({
            path: { id: agentId, request_id: item.interruptId },
            body: { ...payload, run_id: run.runId },
          })
          if (answerFailed(error)) throw new Error(problemMessage(error))
        }
        return
      }

      const last = messages.at(-1)
      const message = last && 'parts' in last ? last : undefined
      if (message) context.sent.add(message.id)
      const { error } = await sendMessage({
        path: { id: agentId },
        body: { message: userText(message), run_id: run.runId, message_id: message?.id },
      })
      if (error) {
        if (message) context.sent.delete(message.id)
        throw new Error(problemMessage(error))
      }
    },

    async cancelRun() {
      await abortAgent({ path: { id: agentId } })
    },
  }
}
