import { describe, expect, test } from 'bun:test'
import type { UIMessage } from '@tanstack/ai/client'
import { TRIGGER_KEY, groupRuns, readFiredTrigger, readTriggerEvent } from './trigger-runs'

const SCOUT_ID = '019a2b3c-4d5e-7f60-8a9b-0c1d2e3f4a5b'
const AT = 1_795_683_012_434

function message(id: string, role: UIMessage['role'], text: string, metadata?: Record<string, unknown>): UIMessage {
  return { id, role, parts: [{ type: 'text', content: text }], ...(metadata ? { metadata } : {}) }
}

const header = '[watch trigger "Orbit" at 2026-11-26T08:46:52.434Z]\n'
const fired = (id: string) => message(id, 'user', `${header}Check it.`, { [TRIGGER_KEY]: { kind: 'watch', name: 'Orbit', at: AT } })

describe('readFiredTrigger', () => {
  test('reads what the server sends', () => {
    expect(readFiredTrigger({ kind: 'webhook', name: 'Deploy', at: AT })).toEqual({ kind: 'webhook', name: 'Deploy', at: new Date(AT) })
    expect(readFiredTrigger({ kind: 'schedule', name: 'Daily', at: null })?.at).toBeNull()
  })

  test('rejects anything else', () => {
    expect(readFiredTrigger(undefined)).toBeNull()
    expect(readFiredTrigger({ kind: 'cron', name: 'x' })).toBeNull()
    expect(readFiredTrigger({ kind: 'watch' })).toBeNull()
  })

  test('reads live events', () => {
    expect(readTriggerEvent({ messageId: 'm1', trigger: { kind: 'watch', name: 'Orbit', at: AT } })?.messageId).toBe('m1')
    expect(readTriggerEvent({ trigger: { kind: 'watch', name: 'Orbit' } })).toBeNull()
  })
})

describe('groupRuns', () => {
  test('folds a trigger and its response, including sub-agent reports, into one run', () => {
    const items = groupRuns([
      message('1', 'user', 'Watch Orbit for me'),
      message('2', 'assistant', 'Done.'),
      fired('3'),
      message('4', 'assistant', ''),
      message('5', 'user', `[sub-agent "Scout" (${SCOUT_ID}) finished: Assess]\nNo research needed.`),
      message('6', 'assistant', 'New task: ORB-142'),
      message('7', 'user', 'Thanks'),
    ])
    expect(items.map((item) => (item.kind === 'run' ? `run:${item.messages.map((m) => m.id).join(',')}` : item.message.id))).toEqual([
      '1',
      '2',
      'run:4,5,6',
      '7',
    ])
    const run = items[2]
    expect(run?.kind === 'run' && run.trigger.id).toBe('3')
    expect(run?.kind === 'run' && run.prompt).toBe('Check it.')
    expect(run?.kind === 'run' && run.quiet).toBe(false)
  })

  test('goes by what the server says, not by how the text looks', () => {
    expect(groupRuns([message('1', 'user', `${header}Check it.`)])[0]?.kind).toBe('message')
    const live = new Map([['1', { kind: 'watch' as const, name: 'Orbit', at: new Date(AT) }]])
    expect(groupRuns([message('1', 'user', `${header}Check it.`)], live)[0]?.kind).toBe('run')
  })

  test('starts a new run at the next trigger', () => {
    const items = groupRuns([fired('1'), message('2', 'assistant', 'A'), fired('3'), message('4', 'assistant', 'B')])
    expect(items.map((item) => item.kind)).toEqual(['run', 'run'])
  })

  test('calls a run quiet when the agent said nothing', () => {
    const silent: UIMessage = {
      id: '2',
      role: 'assistant',
      parts: [
        { type: 'thinking', content: 'Nothing changed.' },
        { type: 'text', content: '  ' },
      ],
    }
    const [run] = groupRuns([fired('1'), silent])
    expect(run?.kind === 'run' && run.quiet).toBe(true)
    const [empty] = groupRuns([fired('1')])
    expect(empty?.kind === 'run' && empty.quiet).toBe(true)
  })
})
