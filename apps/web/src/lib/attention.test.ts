import { expect, test } from 'bun:test'
import type { Agent, AgentStatus, InputRequest } from '@tuttofare/api'
import { attentionItems, latestReply } from './attention'
import { oneClickOptions, pickPayload } from './questions'

const question = (patch: Partial<InputRequest> = {}): InputRequest => ({
  id: 'q',
  kind: 'confirm',
  title: 'Sure?',
  options: [],
  fields: [],
  owners_only: false,
  allow_other: false,
  questions: [],
  asked_at: 1,
  ...patch,
})

const agent = (id: string, status: Partial<AgentStatus>): Agent => ({
  id,
  name: id,
  description: '',
  instructions: '',
  model: 'p/m',
  space_id: 's',
  avatar: { style: 'shapes', seed: id },
  desired_state: 'running',
  max_subagents: 0,
  created_at: 0,
  updated_at: 0,
  status: { state: 'running', busy: false, restarts: 0, pending_input: [], skill_drafts: [], ...status },
})

test('attentionItems puts questions first, then failures, then unread results, oldest first', () => {
  const agents = [
    agent('done', { settled_at: 30 }),
    agent('failed', { state: 'backoff', settled_at: 10 }),
    agent('newer-question', { settled_at: 20, pending_input: [question({ id: 'q2' })] }),
    agent('older-question', { settled_at: 5, pending_input: [question({ id: 'q1' })] }),
    agent('read', { settled_at: 30 }),
    agent('working', { busy: true }),
  ]
  const seen = { done: 0, read: 30, failed: 0, 'newer-question': 0, 'older-question': 0, working: 0 }
  expect(attentionItems(agents, seen).map((item) => `${item.kind}:${item.agent.id}`)).toEqual([
    'question:older-question',
    'question:newer-question',
    'failed:failed',
    'done:done',
  ])
})

test("attentionItems asks the person a sub-agent's question; its results go to its parent", () => {
  const parent = agent('parent', { settled_at: 1 })
  const asking = agent('child', { settled_at: 2, pending_input: [question({ id: 'q-child' })] })
  const finished = agent('other-child', { settled_at: 3 })
  expect(attentionItems([parent], { parent: 1 }, [asking, finished]).map((item) => `${item.kind}:${item.agent.id}`)).toEqual([
    'question:child',
  ])
})

test('latestReply takes the text of the last assistant message that has some', () => {
  expect(
    latestReply([
      { role: 'assistant', content: [{ type: 'text', text: 'Earlier.' }] },
      { role: 'user', content: [{ type: 'text', text: 'Go on' }] },
      { role: 'assistant', content: [{ type: 'text', text: 'Done.' }, { type: 'toolCall', name: 'x' }] },
      { role: 'toolResult', content: [] },
      { role: 'assistant', content: [{ type: 'thinking', thinking: '…' }] },
    ]),
  ).toEqual({ text: 'Done.', failed: false })
  expect(latestReply([{ role: 'user', content: [{ type: 'text', text: 'Hi' }] }])).toBeUndefined()
})

test('latestReply reports a turn that ended in a model error', () => {
  const failed = { role: 'assistant', content: [], stopReason: 'error', errorMessage: '401 invalid x-api-key' }
  expect(latestReply([{ role: 'assistant', content: [{ type: 'text', text: 'Earlier.' }] }, failed])).toEqual({
    text: '401 invalid x-api-key',
    failed: true,
  })
})

test('oneClickOptions and pickPayload', () => {
  const confirm = question({ options: ['Send', 'Hold'] })
  expect(oneClickOptions(confirm)).toEqual(['Send', 'Hold'])
  expect(pickPayload(confirm, 1)).toEqual({ confirmed: false })

  const select = question({ kind: 'select', options: ['A', 'B'] })
  expect(pickPayload(select, 1)).toEqual({ value: 'B' })
  expect(pickPayload({ ...select, ask: 'choice' }, 0)).toEqual({ selected: ['A'] })

  // Needing a note, several picks or fields takes more than one click.
  expect(oneClickOptions({ ...select, allow_other: true })).toBeUndefined()
  expect(oneClickOptions(question({ kind: 'multi_select', options: ['A'] }))).toBeUndefined()
  expect(oneClickOptions({ ...select, owners_only: true })).toBeUndefined()
})
