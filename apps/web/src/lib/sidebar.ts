import type { Agent } from '@tuttofare/api'
import type { Activity } from './agent-activity'
import { subagentPhase } from './subagents'

/** The sidebar's sections, in the order it shows them. */
export type SidebarState = 'needs' | 'working' | 'idle' | 'stopped'
export const sidebarStates: SidebarState[] = ['needs', 'working', 'idle', 'stopped']

/** A sub-agent waiting on the person's answer. */
export const subagentAsks = (child: Agent) => child.status.pending_input.length > 0

/**
 * The section an agent goes in. Questions, failures and unread results need the person, and so
 * does a sub-agent's question: it counts for its parent. Stopped agents need nothing.
 */
export function sidebarState(agent: Agent, activity: Activity, children: readonly Agent[]): SidebarState {
  if (agent.status.state === 'stopped') return 'stopped'
  if (activity === 'needs-input' || activity === 'failed' || activity === 'done' || children.some(subagentAsks)) return 'needs'
  return activity === 'working' ? 'working' : 'idle'
}

const RECENT = 30 * 60_000

/**
 * Whether an agent's sub-agents deserve a look without asking: one asks, works or is starting, or
 * one finished in the last half hour.
 */
export function liveSubagents(children: readonly Agent[], now: number): boolean {
  return children.some((child) => {
    const phase = subagentPhase(child)
    return subagentAsks(child) || phase === 'working' || phase === 'starting' || (child.subtask?.finished_at ?? 0) > now - RECENT
  })
}
