import { expect, test } from 'bun:test'
import type { AgentStatus } from '@tuttofare/api'
import { agentActivity } from './agent-activity'

const status = (patch: Partial<AgentStatus> = {}): AgentStatus => ({
  state: 'running',
  busy: false,
  restarts: 0,
  pending_input: [],
  skill_drafts: [],
  ...patch,
})

test('agentActivity', () => {
  expect(agentActivity(status(), 0)).toBe('idle')
  expect(agentActivity(status({ state: 'stopped' }), 0)).toBe('idle')
  expect(agentActivity(status({ busy: true }), 0)).toBe('working')
  expect(agentActivity(status({ state: 'starting' }), 0)).toBe('working')
  expect(agentActivity(status({ state: 'backoff' }), 0)).toBe('failed')
  // Finished after it was last seen; not before, and not when never seen in this browser.
  expect(agentActivity(status({ settled_at: 20 }), 10)).toBe('done')
  expect(agentActivity(status({ settled_at: 20 }), 20)).toBe('idle')
  expect(agentActivity(status({ settled_at: 20 }), undefined)).toBe('idle')
  // A question outranks everything else.
  const question = { id: 'q', kind: 'confirm' as const, title: 'Sure?', options: [], fields: [], owners_only: false, allow_other: false, questions: [], asked_at: 1 }
  expect(agentActivity(status({ busy: true, settled_at: 20, pending_input: [question] }), 10)).toBe('needs-input')
})
