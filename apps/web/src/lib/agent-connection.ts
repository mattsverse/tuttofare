import { abortAgent, answerInput, isProblem, problemMessage, sendMessage } from '@tuttofare/api'
import {
  BackoffDefaults,
  DurableStreamError,
  FetchError,
  type LiveMode,
  stream,
  type StreamResponse,
} from '@durable-streams/client'
import type { StreamChunk, UIMessage } from '@tanstack/ai/client'
import type { SubscribeConnectionAdapter } from '@tanstack/ai-react'
import { adaptChunk, chunkContext, endFollowedRuns, zInputPayload } from './agui'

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

/** How long to wait before reading again after a read failed for a reason that may pass. */
const RETRY_MS = 2000

/**
 * The client library retries a failed request on a timer the caller cannot stop. `follow` waits
 * between attempts itself, on one it can.
 */
const NO_RETRIES = { ...BackoffDefaults, maxRetries: 0 }

/** The longest a `Retry-After` makes `follow` wait. */
const RETRY_AFTER_MAX_MS = 60_000

/** How long a refusal asks to wait before trying again (`Retry-After`, in seconds), if it says. */
function retryAfter(error: unknown): number | undefined {
  if (!(error instanceof FetchError)) return undefined
  const seconds = Number(error.headers['retry-after'])
  return Number.isFinite(seconds) && seconds > 0 ? Math.min(seconds * 1000, RETRY_AFTER_MAX_MS) : undefined
}

function statusOf(error: unknown): number | undefined {
  if (error instanceof FetchError || error instanceof DurableStreamError) return error.status
  return undefined
}

function wait(ms: number, signal: AbortSignal): Promise<void> {
  return new Promise((resolve) => {
    const done = () => {
      clearTimeout(timer)
      signal.removeEventListener('abort', done)
      resolve()
    }
    const timer = setTimeout(done, ms)
    signal.addEventListener('abort', done)
  })
}

export interface FollowOptions {
  fetch?: typeof fetch
  live?: LiveMode
  /** Called before reading from the start again, when the server no longer has the offset (410). */
  onRestart?: () => void
}

/** A request stopped by the reader. */
function stopped(input: RequestInfo | URL): FetchError {
  return new FetchError(499, 'stopped', undefined, {}, input instanceof Request ? input.url : String(input))
}

/**
 * `fetch` that also stops when `signal` aborts, and starts nothing once it has. The client
 * library watches the caller's signal only once a read is under way, and starts reconnects with
 * signals of its own; it retries what fails with anything but a client error, so a stopped
 * request fails with one.
 */
function stoppedBy(signal: AbortSignal, base: typeof fetch): typeof fetch {
  const guarded = async (input: RequestInfo | URL, init?: RequestInit) => {
    if (signal.aborted) throw stopped(input)
    const stop = init?.signal ? AbortSignal.any([init.signal, signal]) : signal
    try {
      return await base(input, { ...init, signal: stop })
    } catch (error) {
      throw signal.aborted ? stopped(input) : error
    }
  }
  return Object.assign(guarded, { preconnect: base.preconnect })
}

/**
 * Reads the [Durable Streams](https://durablestreams.com) JSON stream at `url` from its start and
 * follows it until `signal` aborts, handing each batch of items to `onItems`. After a failed read it
 * goes on from the last offset it reached, so nothing is read twice; when the server no longer has
 * that offset (410) it starts over. Other refusals (the agent was deleted, the session ended) end it.
 */
export async function follow(
  url: string,
  signal: AbortSignal,
  onItems: (items: readonly unknown[]) => void,
  options: FollowOptions = {},
): Promise<void> {
  let live = options.live ?? 'sse'
  const fetch = stoppedBy(signal, options.fetch ?? globalThis.fetch.bind(globalThis))
  let offset = '-1'
  while (!signal.aborted) {
    let response: StreamResponse | undefined
    try {
      response = await stream({ url, offset, live, json: true, signal, fetch, backoffOptions: NO_RETRIES })
      if (signal.aborted) return
      response.subscribeJson((batch) => {
        // Data from an SSE connection that dropped before saying where it got to comes with the
        // old offset; the reconnect from there sends it again.
        if (batch.offset === offset && batch.items.length > 0) return
        onItems(batch.items)
        offset = batch.offset
      })
      await response.closed
      if (live === false) return
      // The client library ends an SSE read without an error only when it gives up on SSE (a
      // proxy keeps closing it): go on by long-polling rather than trying SSE again.
      if (live === 'sse') live = 'long-poll'
    } catch (error) {
      if (signal.aborted) return
      const status = statusOf(error)
      if (status === 410) {
        options.onRestart?.()
        offset = '-1'
        continue
      }
      // Too many requests passes; other refusals (the agent was deleted, the session ended) do not.
      if (status !== undefined && status >= 400 && status < 500 && status !== 429) return
      await wait(retryAfter(error) ?? RETRY_MS, signal)
    } finally {
      // Stops whatever the read still has going, such as the next long-poll.
      response?.cancel()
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
 * run id the client waits on. The events come from the agent's durable stream, which resumes where
 * it left off when the connection drops.
 */
export function agentConnection(agentId: string): SubscribeConnectionAdapter {
  const context = chunkContext()

  return {
    subscribe(signal) {
      const chunks = new ChunkQueue()
      const reading = new AbortController()
      const stop = () => {
        reading.abort()
        chunks.close()
      }
      if (signal?.aborted) stop()
      signal?.addEventListener('abort', stop)
      const url = new URL(`/api/v1/agents/${encodeURIComponent(agentId)}/events`, window.location.origin)
      const onItems = (items: readonly unknown[]) => {
        for (const item of items) {
          // The server's AG-UI stream (apps/server/src/agents/agui.rs), trusted to match the protocol.
          // oxlint-disable-next-line typescript/no-unsafe-type-assertion
          const chunk = adaptChunk(item as StreamChunk, context)
          if (chunk) chunks.push(chunk)
        }
      }
      const onRestart = () => {
        for (const chunk of endFollowedRuns(context, agentId)) chunks.push(chunk)
      }
      void follow(url.href, reading.signal, onItems, { onRestart }).finally(() => chunks.close())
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
