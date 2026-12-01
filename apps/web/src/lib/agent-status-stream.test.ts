import { afterEach, expect, test } from 'bun:test'
import { type Agent, type AgentStatus, getAgentQueryKey, listAgentsQueryKey, listSubagentsQueryKey } from '@tuttofare/api'
import { QueryObserver } from '@tanstack/react-query'
import { followAgentStatuses } from './agent-activity'
import { queryClient } from './query'

const status = (patch: Partial<AgentStatus> = {}): AgentStatus => ({
  state: 'running',
  busy: false,
  restarts: 0,
  pending_input: [],
  skill_drafts: [],
  ...patch,
})

const agent = (id: string, patch: Partial<AgentStatus> = {}): Agent => ({
  id,
  space_id: 's1',
  name: id,
  description: '',
  avatar: { style: 'bottts-neutral', seed: id },
  model: 'anthropic/claude-sonnet-5-5',
  instructions: '',
  desired_state: 'running',
  status: status(patch),
  max_subagents: 3,
  created_at: 0,
  updated_at: 0,
})

const agentsKey = listAgentsQueryKey({ path: { space_id: 's1' } })
const subagentsKey = listSubagentsQueryKey({ path: { id: 'a' } })
const pageKey = getAgentQueryKey({ path: { id: 'a' } })

/**
 * The server's lists, read by active observers as the app's components would. Returns the number of
 * fetches of each.
 */
function serve(lists: { agents: () => Agent[] | Promise<Agent[]>; subagents: () => Agent[]; page?: () => Agent }) {
  const fetches = { agents: 0, subagents: 0, page: 0 }
  const observers = [
    new QueryObserver(queryClient, {
      queryKey: agentsKey,
      queryFn: () => (fetches.agents++, lists.agents()),
      staleTime: Infinity,
    }),
    new QueryObserver(queryClient, {
      queryKey: subagentsKey,
      queryFn: () => (fetches.subagents++, lists.subagents()),
      staleTime: Infinity,
    }),
    new QueryObserver(queryClient, {
      queryKey: pageKey,
      queryFn: () => (fetches.page++, lists.page?.() ?? agent('a')),
      staleTime: Infinity,
    }),
  ]
  const unsubscribes = observers.map((observer) => observer.subscribe(() => {}))
  return { fetches, stop: () => unsubscribes.forEach((unsubscribe) => unsubscribe()) }
}

/**
 * Answers each request with the next response, recording the offsets asked for. Once they run out
 * it answers 404 (the follower ends), or with `hold`, waits until the reader stops, as a live read
 * with nothing new does.
 */
function fakeServer(responses: Array<() => Response>, { hold = false } = {}) {
  const offsets: Array<string | null> = []
  const { promise: done, resolve: drained } = Promise.withResolvers<void>()
  const fetch = async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = new URL(input instanceof Request ? input.url : input)
    offsets.push(url.searchParams.get('offset'))
    const next = responses.shift()
    if (next) return next()
    drained()
    if (!hold) return new Response(null, { status: 404 })
    return new Promise<Response>((_, reject) =>
      init?.signal?.addEventListener('abort', () => reject(new DOMException('stopped', 'AbortError'))),
    )
  }
  return { offsets, done, fetch: Object.assign(fetch, { preconnect: () => {} }) }
}

const items = (body: unknown[], next: string) => () =>
  new Response(JSON.stringify(body), {
    headers: { 'content-type': 'application/json', 'stream-next-offset': next, 'stream-up-to-date': 'true' },
  })
const gone = () => new Response(JSON.stringify({ code: 'offset_gone' }), { status: 410 })
const follow = (server: ReturnType<typeof fakeServer>, signal = new AbortController().signal) =>
  followAgentStatuses('s1', signal, { fetch: server.fetch, live: 'long-poll', origin: 'http://test' })

/** Follows `server` until it has nothing more to say, then runs `then` while still following. */
async function following(server: ReturnType<typeof fakeServer>, then: () => Promise<void>) {
  const reading = new AbortController()
  const followed = follow(server, reading.signal)
  await server.done
  await settle()
  await then()
  reading.abort()
  await followed
}

/** Answers the loads waiting in `answers`, in order, including those they start. */
async function answerAll(answers: Array<() => void>) {
  while (answers.length > 0) {
    answers.shift()?.()
    for (let i = 0; i < 5; i++) await settle()
  }
}
const listed = () => queryClient.getQueryData<Agent[]>(agentsKey)?.map((a) => `${a.id}:${a.status.busy}:${a.status.state}`)
const settle = () => new Promise((resolve) => setTimeout(resolve, 0))

afterEach(() => queryClient.clear())

test('follows statuses and removals into the agent list', async () => {
  const agents = [agent('a'), agent('b'), agent('c')]
  const lists = serve({ agents: () => agents, subagents: () => [] })
  await settle()
  const server = fakeServer([
    items([{ type: 'status', agent_id: 'a', status: status({ busy: true }) }], 'run1-1'),
    items([{ type: 'removed', agent_id: 'b' }, { type: 'nonsense' }], 'run1-2'),
  ])
  await follow(server)
  lists.stop()
  expect(server.offsets).toEqual(['-1', 'run1-1', 'run1-2'])
  expect(listed()).toEqual(['a:true:running', 'c:false:running'])
})

test('starting to follow refetches agents deleted while nobody followed', async () => {
  // Fetched while the space was open earlier, and still fresh.
  let agents = [agent('a'), agent('gone')]
  let subagents = [agent('gone')]
  const lists = serve({ agents: () => agents, subagents: () => subagents })
  await settle()
  agents = [agent('a')]
  subagents = []
  // The start of the stream has every agent there is, and says nothing of `gone`.
  await follow(fakeServer([items([{ type: 'status', agent_id: 'a', status: status() }], 'run1-1')]))
  await settle()
  lists.stop()
  expect(listed()).toEqual(['a:false:running'])
  expect(queryClient.getQueryData<Agent[]>(subagentsKey)).toEqual([])
})

test('a server restart refetches the agents and reads from the start', async () => {
  let agents = [agent('a'), agent('b')]
  let subagents = [agent('b')]
  const lists = serve({ agents: () => agents, subagents: () => subagents })
  await settle()
  const server = fakeServer([
    items([{ type: 'status', agent_id: 'a', status: status() }], 'run1-1'),
    () => {
      // Deleted while the server was down: its removal went with the server's memory.
      agents = [agent('a', { state: 'backoff' })]
      subagents = []
      return gone()
    },
    items([{ type: 'status', agent_id: 'a', status: status({ state: 'backoff' }) }], 'run2-1'),
  ])
  const before = { ...lists.fetches }
  await follow(server)
  await settle()
  lists.stop()
  expect(server.offsets).toEqual(['-1', 'run1-1', '-1', 'run2-1'])
  // Once when following started, once after the restart.
  expect(lists.fetches.agents - before.agents).toBe(2)
  expect(lists.fetches.subagents - before.subagents).toBe(2)
  expect(lists.fetches.page - before.page).toBe(2)
  expect(listed()).toEqual(['a:false:backoff'])
  expect(queryClient.getQueryData<Agent[]>(subagentsKey)).toEqual([])
})

test('a load in flight when an item comes does not undo it', async () => {
  // The server's list, each load answered when the test says, with what it read when it started.
  let onServer = [agent('a'), agent('b')]
  const answers: Array<() => void> = []
  const lists = serve({
    agents: () => {
      const read = onServer
      return new Promise<Agent[]>((resolve) => answers.push(() => resolve(read)))
    },
    subagents: () => [],
  })
  await settle()
  answers.shift()?.()
  await settle()
  // Following starts a load, which reads the list before `a` starts working and `b` is deleted,
  // and answers after the stream said so.
  const server = fakeServer(
    [
      () => {
        onServer = [agent('a', { busy: true })]
        return items(
          [
            { type: 'status', agent_id: 'a', status: status({ busy: true }) },
            { type: 'removed', agent_id: 'b' },
          ],
          'run1-1',
        )()
      },
    ],
    { hold: true },
  )
  await following(server, () => answerAll(answers))
  lists.stop()
  expect(listed()).toEqual(['a:true:running'])
})

test('a page not shown when the server restarted loads afresh when it is next', async () => {
  // Shown earlier, then left: cached and inactive.
  queryClient.setQueryData<Agent>(pageKey, { ...agent('a'), name: 'Old name' })
  const server = fakeServer([
    items([{ type: 'status', agent_id: 'a', status: status() }], 'run1-1'),
    gone,
    items([{ type: 'status', agent_id: 'a', status: status({ state: 'stopped' }) }], 'run2-1'),
  ])
  await follow(server)
  let fetches = 0
  const page = new QueryObserver(queryClient, {
    queryKey: pageKey,
    queryFn: () => (fetches++, { ...agent('a', { state: 'stopped' }), name: 'New name', desired_state: 'stopped' as const }),
    staleTime: 30_000,
  })
  const unsubscribe = page.subscribe(() => {})
  await settle()
  unsubscribe()
  expect(fetches).toBe(1)
  expect(queryClient.getQueryData<Agent>(pageKey)?.name).toBe('New name')
})

test('a newer status wins over an older one and a load in flight, on every query', async () => {
  const onServer = [agent('a')]
  const answers: Array<() => void> = []
  const lists = serve({
    agents: () => {
      const read = onServer
      return new Promise<Agent[]>((resolve) => answers.push(() => resolve(read)))
    },
    subagents: () => [],
  })
  await settle()
  answers.shift()?.()
  await settle()
  // Following starts a load of the list; `a` starts and finishes work while it is out.
  const server = fakeServer(
    [
      items([{ type: 'status', agent_id: 'a', status: status({ busy: true }) }], 'run1-1'),
      items([{ type: 'status', agent_id: 'a', status: status({ busy: false, settled_at: 5 }) }], 'run1-2'),
    ],
    { hold: true },
  )
  await following(server, () => answerAll(answers))
  lists.stop()
  expect(listed()).toEqual(['a:false:running'])
  expect(queryClient.getQueryData<Agent>(pageKey)?.status.busy).toBe(false)
})

test('loads finish however often statuses change', async () => {
  const answers: Array<() => void> = []
  const lists = serve({
    agents: () => new Promise<Agent[]>((resolve) => answers.push(() => resolve([agent('a')]))),
    subagents: () => [],
  })
  await settle()
  const changes = Array.from({ length: 25 }, (_, i) =>
    items([{ type: 'status', agent_id: 'a', status: status({ busy: i % 2 === 0 }) }], `run1-${i + 1}`),
  )
  // The loads out while `a` changed 25 times answer once it is done: none was stopped.
  await following(fakeServer(changes, { hold: true }), async () => {
    for (const answer of answers.splice(0)) answer()
    for (let i = 0; i < 5; i++) await settle()
  })
  lists.stop()
  expect(answers).toEqual([])
  expect(listed()).toEqual(['a:true:running'])
})

test('a page that loaded a deleted agent before its removal loads again', async () => {
  const answers: Array<() => void> = []
  let fetches = 0
  const page = new QueryObserver(queryClient, {
    queryKey: pageKey,
    queryFn: () => {
      fetches++
      // Read before `a` was deleted.
      return new Promise<Agent>((resolve) => answers.push(() => resolve(agent('a'))))
    },
    staleTime: Infinity,
  })
  const unsubscribe = page.subscribe(() => {})
  await settle()
  await following(fakeServer([items([{ type: 'removed', agent_id: 'a' }], 'run1-1')], { hold: true }), async () => {
    answers.shift()?.()
    for (let i = 0; i < 5; i++) await settle()
  })
  unsubscribe()
  expect(fetches).toBeGreaterThan(1)
  expect(answers.length).toBeGreaterThan(0)
})

test('a first load out when following starts or restarts loads again after', async () => {
  // The list as the server had it when each load read it.
  let onServer = [agent('a'), agent('gone')]
  const answers: Array<() => void> = []
  const lists = serve({
    agents: () => {
      const read = onServer
      return new Promise<Agent[]>((resolve) => answers.push(() => resolve(read)))
    },
    subagents: () => [],
  })
  await settle()
  // `gone` is deleted and the server restarts while that first load is out: the removal is lost.
  onServer = [agent('a')]
  const server = fakeServer(
    [items([{ type: 'status', agent_id: 'a', status: status() }], 'run1-1'), gone, items([], 'run2-0')],
    { hold: true },
  )
  await following(server, () => answerAll(answers))
  lists.stop()
  expect(listed()).toEqual(['a:false:running'])
})
