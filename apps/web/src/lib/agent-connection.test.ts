import { expect, test } from 'bun:test'
import { answerFailed, follow } from './agent-connection'

const problem = (code: string) => ({ type: 'about:blank', title: 'Conflict', status: 409, code })

test('an answer to a question already answered or expired is fine', () => {
  expect(answerFailed(undefined)).toBe(false)
  expect(answerFailed(problem('input_not_pending'))).toBe(false)
})

test('other refusals fail, so the question stays open', () => {
  expect(answerFailed(problem('control_taken'))).toBe(true)
  expect(answerFailed(problem('invalid_answer'))).toBe(true)
  expect(answerFailed(new Error('offline'))).toBe(true)
})

/** A server for `follow`: answers each request with the next response, recording what was asked. */
function fakeServer(responses: Array<() => Response>, delay = 0) {
  const asked: string[] = []
  const signals: AbortSignal[] = []
  const fetch = async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = new URL(input instanceof Request ? input.url : input)
    asked.push(url.search)
    if (init?.signal) signals.push(init.signal)
    if (delay) await new Promise((resolve) => setTimeout(resolve, delay))
    const next = responses.shift()
    return next ? next() : new Response(null, { status: 404 })
  }
  return { asked, signals, fetch: Object.assign(fetch, { preconnect: () => {} }) }
}

const items = (body: unknown[], next: string) => () =>
  new Response(JSON.stringify(body), {
    headers: { 'content-type': 'application/json', 'stream-next-offset': next, 'stream-up-to-date': 'true' },
  })
const status = (code: number) => () => new Response(JSON.stringify({ code: 'x' }), { status: code })

test('follows from the last offset and starts over when it is gone', async () => {
  const server = fakeServer([
    items(['a'], '01'),
    items(['b'], '02'),
    // The server lost its data: the offset is gone.
    status(410),
    items(['snapshot'], '01'),
    // The agent was deleted.
    status(404),
  ])
  const seen: unknown[] = []
  await follow('http://test/events', new AbortController().signal, (batch) => seen.push(...batch), {
    fetch: server.fetch,
    live: 'long-poll',
  })
  expect(seen).toEqual(['a', 'b', 'snapshot'])
  const offsets = server.asked.map((search) => new URLSearchParams(search).get('offset'))
  expect(offsets).toEqual(['-1', '01', '02', '-1', '01'])
})

test('stops when aborted', async () => {
  const reading = new AbortController()
  const server = fakeServer([items(['a'], '01')])
  await follow(
    'http://test/events',
    reading.signal,
    () => reading.abort(),
    { fetch: server.fetch, live: false },
  )
  expect(reading.signal.aborted).toBe(true)
})

test('leaves no read running once it ends', async () => {
  const server = fakeServer([items(['a'], '01'), status(410), items(['b'], '01'), status(404)])
  await follow('http://test/events', new AbortController().signal, () => {}, {
    fetch: server.fetch,
    live: 'long-poll',
  })
  expect(server.signals.length).toBeGreaterThan(0)
  expect(server.signals.every((signal) => signal.aborted)).toBe(true)
})

test('an abort while the first read starts ends it', async () => {
  const reading = new AbortController()
  const server = fakeServer([items(['a'], '01')], 20)
  const seen: unknown[] = []
  const following = follow('http://test/events', reading.signal, (batch) => seen.push(...batch), {
    fetch: server.fetch,
    live: 'long-poll',
  })
  reading.abort()
  await following
  expect(seen).toEqual([])
  expect(server.signals.every((signal) => signal.aborted)).toBe(true)
})

test('starts over from the beginning when the offset is gone, after dropping what it followed', async () => {
  const server = fakeServer([items(['a'], '01'), status(410), items(['b'], '01'), status(404)])
  const seen: unknown[] = []
  await follow('http://test/events', new AbortController().signal, (batch) => seen.push(...batch), {
    fetch: server.fetch,
    live: 'long-poll',
    onRestart: () => seen.push('restart'),
  })
  expect(seen).toEqual(['a', 'restart', 'b'])
})

test('ignores data that comes without moving the offset', async () => {
  // Data that ends up at the offset the read started from was not taken: it comes again.
  const server = fakeServer([items(['a'], '01'), items(['b'], '01'), items(['b', 'c'], '03'), status(404)])
  const seen: unknown[] = []
  await follow('http://test/events', new AbortController().signal, (batch) => seen.push(...batch), {
    fetch: server.fetch,
    live: 'long-poll',
  })
  expect(seen).toEqual(['a', 'b', 'c'])
})

test('an abort reaches a read the client library has not started watching', async () => {
  const reading = new AbortController()
  // A request that only ends when it is aborted, as a long-poll with nothing new.
  const hanging = Object.assign(
    (_input: RequestInfo | URL, init?: RequestInit) =>
      new Promise<Response>((_resolve, reject) => {
        init?.signal?.addEventListener('abort', () => reject(new DOMException('aborted', 'AbortError')))
      }),
    { preconnect: () => {} },
  )
  const following = follow('http://test/events', reading.signal, () => {}, { fetch: hanging, live: 'long-poll' })
  reading.abort()
  const ended = await Promise.race([following.then(() => true), new Promise((r) => setTimeout(() => r(false), 500))])
  expect(ended).toBe(true)
})

test('an abort ends the wait after a failed read', async () => {
  const reading = new AbortController()
  // Busy, come back in two minutes.
  const server = fakeServer([
    () => new Response(null, { status: 503, headers: { 'retry-after': '120' } }),
  ])
  const following = follow('http://test/events', reading.signal, () => {}, { fetch: server.fetch, live: 'long-poll' })
  await new Promise((resolve) => setTimeout(resolve, 50))
  reading.abort()
  const ended = await Promise.race([following.then(() => true), new Promise((r) => setTimeout(() => r(false), 500))])
  expect(ended).toBe(true)
})

test('waits out a rate limit, as long as it asks', async () => {
  const server = fakeServer([
    () => new Response(null, { status: 429, headers: { 'retry-after': '0.05' } }),
    items(['a'], '01'),
    status(404),
  ])
  const seen: unknown[] = []
  await follow('http://test/events', new AbortController().signal, (batch) => seen.push(...batch), {
    fetch: server.fetch,
    live: 'long-poll',
  })
  expect(seen).toEqual(['a'])
})

test('keeps long-polling once SSE gave up behind a proxy that closes it', async () => {
  const reading = new AbortController()
  const asked: string[] = []
  const fetch = Object.assign(
    (input: RequestInfo | URL) => {
      const url = new URL(input instanceof Request ? input.url : input)
      asked.push(url.searchParams.get('live') ?? 'catch-up')
      if (url.searchParams.get('live') === 'sse') {
        // Closed at once, as a buffering proxy does.
        return Promise.resolve(
          new Response('', { headers: { 'content-type': 'text/event-stream', 'stream-next-offset': '01' } }),
        )
      }
      if (url.searchParams.get('live') === 'long-poll') reading.abort()
      return Promise.resolve(items([], '01')())
    },
    { preconnect: () => {} },
  )
  await follow('http://test/events', reading.signal, () => {}, { fetch })
  expect(asked).toContain('long-poll')
  // It gave up on SSE once, not on every attempt.
  expect(asked.filter((live) => live === 'catch-up').length).toBeLessThanOrEqual(2)
}, 20_000)
