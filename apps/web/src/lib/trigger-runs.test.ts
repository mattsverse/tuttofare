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

const watch = (at = AT) => ({ kind: 'watch' as const, name: 'Orbit', at: new Date(at) })
/** The next chunk of a streaming reply: a new object for the message, as the chat hands it over. */
const grow = (reply: UIMessage, text: string): UIMessage => ({ ...reply, parts: [{ type: 'text', content: text }] })

describe('groupRuns, given the previous items', () => {
  test('keeps the items a chunk did not touch', () => {
    const history = [message('1', 'user', 'Hi'), message('2', 'assistant', 'Hello'), fired('3'), message('4', 'assistant', 'Seen')]
    const ask = message('5', 'user', 'Go')
    const reply = message('6', 'assistant', 'Wor')
    const before = groupRuns([...history, ask, reply])
    const after = groupRuns([...history, ask, grow(reply, 'Working')], new Map(), before)
    expect(after).not.toBe(before)
    expect(before.map((item) => item.kind)).toEqual(['message', 'message', 'run', 'message', 'message'])
    for (const index of [0, 1, 2, 3]) expect(after[index]).toBe(before[index])
    expect(after[4]).not.toBe(before[4])
    expect(after[4]?.kind === 'message' && after[4].message.parts).toEqual([{ type: 'text', content: 'Working' }])
  })

  test('renews only the run a reply streams into, keeping its finished messages', () => {
    const [ask, trigger] = [message('0', 'user', 'Watch it'), fired('1')]
    const tool: UIMessage = { id: '2', role: 'assistant', parts: [{ type: 'thinking', content: 'Look' }] }
    const reply = message('3', 'assistant', 'New')
    const before = groupRuns([ask, trigger, tool, reply])
    const after = groupRuns([ask, trigger, tool, grow(reply, 'New task')], new Map(), before)
    expect(after[0]).toBe(before[0])
    const [run, earlier] = [after[1], before[1]]
    if (run?.kind !== 'run' || earlier?.kind !== 'run') throw new Error('expected a run')
    expect(run).not.toBe(earlier)
    expect(run.messages[0]).toBe(earlier.messages[0])
  })

  test('hands back the same list when nothing changed', () => {
    const messages = [message('1', 'user', 'Hi'), fired('2'), message('3', 'assistant', 'Done')]
    const before = groupRuns(messages)
    expect(groupRuns(messages, new Map(), before)).toBe(before)
    // A new map with the same triggers changes nothing either.
    const live = new Map([['2', watch()]])
    expect(groupRuns(messages, live, before)).toBe(before)
  })

  test('folds a run once its trigger arrives after its messages', () => {
    const messages = [message('1', 'user', 'Hi'), message('2', 'user', `${header}Check it.`), message('3', 'assistant', 'Checked')]
    const before = groupRuns(messages)
    expect(before.map((item) => item.kind)).toEqual(['message', 'message', 'message'])
    const after = groupRuns(messages, new Map([['2', watch()]]), before)
    expect(after.map((item) => item.kind)).toEqual(['message', 'run'])
    expect(after[0]).toBe(before[0])
    expect(after[1]?.kind === 'run' && after[1].messages.map((m) => m.id)).toEqual(['3'])
    // Another trigger arriving later leaves this run as it was.
    const later = groupRuns(messages, new Map([['2', watch()], ['9', watch()]]), after)
    expect(later).toBe(after)
  })

  test('renews a run whose trigger changed', () => {
    const messages = [message('1', 'user', '[watch trigger "Orbit"]\nCheck it.'), message('2', 'assistant', 'Checked')]
    const before = groupRuns(messages, new Map([['1', watch()]]))
    const after = groupRuns(messages, new Map([['1', watch(AT + 1)]]), before)
    expect(after[0]).not.toBe(before[0])
    expect(after[0]?.kind === 'run' && after[0].fired.at).toEqual(new Date(AT + 1))
  })

  test('gives the same items whatever it was given before', () => {
    const messages = [message('1', 'user', 'Hi'), fired('2'), message('3', 'assistant', 'A'), message('4', 'user', 'B')]
    const unrelated = groupRuns([fired('4'), message('3', 'assistant', 'Other'), message('2', 'user', 'x')])
    expect(groupRuns(messages, new Map(), unrelated)).toEqual(groupRuns(messages))
  })
})
