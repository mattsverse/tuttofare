import {
  type Agent,
  type AgentStatus,
  getAgentQueryKey,
  listAgentMemoriesQueryKey,
  listAgentsQueryKey,
  listSkillsQueryKey,
  listTriggersQueryKey,
} from '@tuttofare/api'
import { matchQuery, type Query, type QueryFilters } from '@tanstack/react-query'
import { useEffect, useSyncExternalStore } from 'react'
import { zAgentStatusItem } from '@tuttofare/api/zod'
import * as z from 'zod/mini'
import { follow, type FollowOptions } from './agent-connection'
import { queryClient } from './query'

/** What the sidebar shows next to an agent. `idle` shows nothing. */
export type Activity = 'needs-input' | 'working' | 'done' | 'failed' | 'idle'

/**
 * `done` means the agent finished work after `seenAt`, the last time this browser showed its
 * conversation. Questions win over everything: the agent is blocked on them.
 */
export function agentActivity(status: AgentStatus, seenAt: number | undefined): Activity {
  if (status.pending_input.length > 0) return 'needs-input'
  if (status.state === 'backoff') return 'failed'
  if (status.state === 'starting' || (status.state === 'running' && status.busy)) return 'working'
  if (status.settled_at != null && seenAt !== undefined && status.settled_at > seenAt) return 'done'
  return 'idle'
}

// Seen marks live in this browser only: epoch ms per agent id.
const SEEN_KEY = 'tuttofare:seen'
const listeners = new Set<() => void>()
let seen: Record<string, number> = readSeen()

function readSeen(): Record<string, number> {
  try {
    return z.record(z.string(), z.number()).safeParse(JSON.parse(localStorage.getItem(SEEN_KEY) ?? '{}')).data ?? {}
  } catch {
    return {}
  }
}

/** Records that the agent's work up to `at` has been seen. Never moves a mark backwards. */
export function markSeen(id: string, at: number) {
  if ((seen[id] ?? -1) >= at) return
  seen = { ...seen, [id]: at }
  try {
    localStorage.setItem(SEEN_KEY, JSON.stringify(seen))
  } catch {
    // Private mode or full storage: marks last until reload.
  }
  for (const listener of listeners) listener()
}

export function useSeen(): Record<string, number> {
  return useSyncExternalStore(
    (listener) => {
      listeners.add(listener)
      return () => listeners.delete(listener)
    },
    () => seen,
  )
}

/** Every cached `listSubagents` query, whatever its parent: query keys match partially. */
const subagentLists = { queryKey: [{ _id: 'listSubagents' }] }
/** Every cached `getAgent` query, whatever its agent. */
const agentPages = { queryKey: [{ _id: 'getAgent' }] }
/** Every cached `getAgentSkills` query, whatever its agent. */
export const agentSkillLists = { queryKey: [{ _id: 'getAgentSkills' }] }

function applyStatus(spaceId: string, agentId: string, status: AgentStatus) {
  const agentsKey = listAgentsQueryKey({ path: { space_id: spaceId } })
  let known = false
  let isSubagent = false
  let settled = false
  const update = (agents: Agent[] | undefined) =>
    agents?.map((agent) => {
      if (agent.id !== agentId) return agent
      known = true
      isSubagent = agent.subtask != null
      settled = status.settled_at !== agent.status.settled_at
      return { ...agent, status }
    })
  queryClient.setQueryData<Agent[]>(agentsKey, update)
  queryClient.setQueriesData<Agent[]>(subagentLists, update)
  const path = { path: { id: agentId } }
  queryClient.setQueryData<Agent>(getAgentQueryKey(path), (agent) => agent && { ...agent, status })
  // An agent seen nowhere is new: a person's (the sidebar) or an agent's sub-agent (its tray). A
  // sub-agent that settled has a new report and task state.
  if (!known) void queryClient.invalidateQueries(subagentLists)
  if (!known || (settled && !isSubagent)) void queryClient.invalidateQueries({ queryKey: agentsKey })
  if (settled && isSubagent) void queryClient.invalidateQueries(subagentLists)
  // The agent may have changed its own description, avatar, schedules or skills while it worked.
  // A skill it deleted may have been on for other agents too.
  if (settled) {
    void queryClient.invalidateQueries({ queryKey: getAgentQueryKey(path) })
    void queryClient.invalidateQueries({ queryKey: listTriggersQueryKey(path) })
    void queryClient.invalidateQueries({ queryKey: listSkillsQueryKey({ path: { space_id: spaceId } }) })
    void queryClient.invalidateQueries(agentSkillLists)
  }
}

/** Drops a deleted agent from every list it is in; a page showing it finds it gone. */
function removeAgent(spaceId: string, agentId: string) {
  const update = (agents: Agent[] | undefined) => agents?.filter((agent) => agent.id !== agentId)
  queryClient.setQueryData<Agent[]>(listAgentsQueryKey({ path: { space_id: spaceId } }), update)
  queryClient.setQueriesData<Agent[]>(subagentLists, update)
  void queryClient.invalidateQueries({ queryKey: getAgentQueryKey({ path: { id: agentId } }) })
}

/**
 * Refetches what a read from the start of the stream cannot correct: it has the status of every
 * agent there is, but says nothing of agents deleted while nobody followed (a removal the client
 * missed, or that a server restart forgot).
 */
function refetchAgents(spaceId: string) {
  for (const filter of [{ queryKey: listAgentsQueryKey({ path: { space_id: spaceId } }) }, subagentLists, agentPages]) {
    // Those not shown load when they are next; marking them stale would not last, as the stream's
    // statuses written into them mark them fresh again.
    queryClient.removeQueries({ ...filter, type: 'inactive' })
    reload(filter)
  }
}

/** Refetches the queries `filter` matches, after any read from the server before now. */
function reload(filter: QueryFilters) {
  // A refetch would join a first load already out, which may have read the server before now:
  // stop those, so the loads that follow start after.
  const firstLoads = { ...filter, predicate: (query: Query) => query.state.data === undefined }
  void queryClient.cancelQueries(firstLoads).then(() => queryClient.invalidateQueries(filter))
}


type Latest = Map<string, AgentStatus | 'removed'>

/** Every cached `listAgents` query, whatever its space. */
const agentLists = { queryKey: [{ _id: 'listAgents' }] }

/**
 * Lays the latest stream items over what a load of an agent list or page brought. The load may
 * have read the server before an item the stream has delivered since: without this, it would
 * bring back a deleted agent or an older status, and the stream, already past them, would never
 * say otherwise. (A load that read a newer status than the stream has delivered is corrected when
 * the stream delivers it, which it will: a status is in the stream before anyone can read it.)
 */
function keepLatest(latest: Latest) {
  const statusOf = (agent: Agent) => {
    const item = latest.get(agent.id)
    return item && item !== 'removed' ? { ...agent, status: item } : agent
  }
  return queryClient.getQueryCache().subscribe((event) => {
    // Loads only: writes from here (and the stream's) are manual.
    if (event.type !== 'updated' || event.action.type !== 'success' || event.action.manual) return
    if (matchQuery(agentLists, event.query) || matchQuery(subagentLists, event.query)) {
      queryClient.setQueryData<Agent[]>(event.query.queryKey, (agents) =>
        agents?.filter((agent) => latest.get(agent.id) !== 'removed').map(statusOf),
      )
    } else if (matchQuery(agentPages, event.query)) {
      const id = queryClient.getQueryData<Agent>(event.query.queryKey)?.id
      // A page of an agent since deleted loads again, to find it gone.
      if (id !== undefined && latest.get(id) === 'removed') {
        void queryClient.invalidateQueries({ queryKey: event.query.queryKey, exact: true })
      } else {
        queryClient.setQueryData<Agent>(event.query.queryKey, (agent) => agent && statusOf(agent))
      }
    }
  })
}

/**
 * Follows the statuses of every agent of the space into the query cache until `signal` aborts.
 * Each read from the start (the first, and after the server no longer has the offset reached
 * because it restarted) has every agent's status, and refetches the agents.
 */
export function followAgentStatuses(
  spaceId: string,
  signal: AbortSignal,
  { origin = window.location.origin, ...options }: Pick<FollowOptions, 'fetch' | 'live'> & { origin?: string } = {},
) {
  const url = new URL(`/api/v1/spaces/${encodeURIComponent(spaceId)}/agents/events`, origin)
  const latest: Latest = new Map()
  const onItems = (items: readonly unknown[]) => {
    for (const raw of items) {
      const item = zAgentStatusItem.safeParse(raw)
      if (!item.success) continue
      if (item.data.type === 'status') {
        latest.set(item.data.agent_id, item.data.status)
        applyStatus(spaceId, item.data.agent_id, item.data.status)
        // An agent that is not working may have changed its memories since they were read: in a run
        // that settled, stopped or crashed, maybe one this stream never saw, as it keeps only each
        // agent's latest status. Statuses change rarely, and only searches on screen load again.
        // Without a query, the key matches every search.
        if (!item.data.status.busy) {
          reload({ queryKey: listAgentMemoriesQueryKey({ path: { id: item.data.agent_id } }) })
        }
      } else {
        latest.set(item.data.agent_id, 'removed')
        removeAgent(spaceId, item.data.agent_id)
      }
    }
  }
  const stopKeeping = keepLatest(latest)
  refetchAgents(spaceId)
  const onRestart = () => {
    refetchAgents(spaceId)
    // An agent's status may read the same after the restart though it saved memories meanwhile,
    // such as one still in its first run.
    reload({ queryKey: [{ _id: 'listAgentMemories' }] })
  }
  return follow(url.href, signal, onItems, { ...options, onRestart }).finally(stopKeeping)
}

/** Keeps the status of every agent of the space current in the query cache, from the server's stream. */
export function useAgentStatusStream(spaceId: string) {
  useEffect(() => {
    const reading = new AbortController()
    void followAgentStatuses(spaceId, reading.signal)
    return () => reading.abort()
  }, [spaceId])
}
