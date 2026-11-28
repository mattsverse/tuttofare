import {
  type Agent,
  type AgentStatus,
  getAgentQueryKey,
  listAgentsQueryKey,
  listSkillsQueryKey,
  listTriggersQueryKey,
} from '@tuttofare/api'
import { useEffect, useSyncExternalStore } from 'react'
import { zAgentStatusEvent } from '@tuttofare/api/zod'
import * as z from 'zod/mini'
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

/** Keeps the status of every agent of the space current in the query cache, from the server's stream. */
export function useAgentStatusStream(spaceId: string) {
  useEffect(() => {
    const source = new EventSource(`/api/v1/spaces/${encodeURIComponent(spaceId)}/agents/events`)
    source.addEventListener('status', (message) => {
      const event = zAgentStatusEvent.safeParse(JSON.parse(message.data))
      if (event.success) applyStatus(spaceId, event.data.agent_id, event.data.status)
    })
    const agentsKey = listAgentsQueryKey({ path: { space_id: spaceId } })
    const refetch = () => void queryClient.invalidateQueries({ queryKey: agentsKey })
    source.addEventListener('lagged', refetch)
    // EventSource reconnects by itself; changes made meanwhile come with the first events.
    source.addEventListener('open', refetch)
    return () => source.close()
  }, [spaceId])
}
