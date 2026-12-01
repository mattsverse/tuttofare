import { expect, test } from 'bun:test'
import type { Agent, AgentStatus, InputRequest, Subtask } from '@tuttofare/api'
import { liveSubagents, sidebarState } from './sidebar'

const question: InputRequest = { id: 'q', kind: 'confirm', title: 'Sure?', options: [], fields: [], owners_only: false, allow_other: false, questions: [], asked_at: 1 }

const agent = (status: Partial<AgentStatus> = {}, subtask?: Partial<Subtask>): Agent => ({
  id: 'a',
  name: 'a',
  description: '',
  instructions: '',
  model: 'p/m',
  space_id: 's',
  avatar: { style: 'shapes', seed: 'a' },
  desired_state: 'running',
  max_subagents: 0,
  created_at: 0,
  updated_at: 0,
  status: { state: 'running', busy: false, restarts: 0, pending_input: [], skill_drafts: [], ...status },
  subtask: subtask && { parent_id: 'p', task: 't', state: 'working', computer: 'shared', ...subtask },
})

test('sidebarState sorts agents into sections', () => {
  expect(sidebarState(agent(), 'needs-input', [])).toBe('needs')
  expect(sidebarState(agent(), 'failed', [])).toBe('needs')
  expect(sidebarState(agent(), 'done', [])).toBe('needs')
  expect(sidebarState(agent(), 'working', [])).toBe('working')
  expect(sidebarState(agent(), 'idle', [])).toBe('idle')
  expect(sidebarState(agent({ state: 'stopped' }), 'done', [])).toBe('stopped')
  // A sub-agent's question counts for its parent, unless the parent is stopped.
  const asking = agent({ pending_input: [question] }, {})
  expect(sidebarState(agent(), 'idle', [asking])).toBe('needs')
  expect(sidebarState(agent({ state: 'stopped' }), 'idle', [asking])).toBe('stopped')
})

test('liveSubagents opens lists with work in progress or just finished', () => {
  const now = 10 * 60 * 60_000
  expect(liveSubagents([], now)).toBe(false)
  expect(liveSubagents([agent({ busy: true }, {})], now)).toBe(true)
  expect(liveSubagents([agent({ pending_input: [question] }, { state: 'working' })], now)).toBe(true)
  expect(liveSubagents([agent({}, { state: 'done', finished_at: now - 5 * 60_000 })], now)).toBe(true)
  expect(liveSubagents([agent({}, { state: 'done', finished_at: now - 2 * 60 * 60_000 })], now)).toBe(false)
})
