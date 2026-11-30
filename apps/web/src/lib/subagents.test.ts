import { describe, expect, test } from 'bun:test'
import { parseSubagentNote, spawnedId } from './subagents'

const id = '019a2b3c-4d5e-7f60-8a9b-0c1d2e3f4a5b'

describe('parseSubagentNote', () => {
  test('reads reports, keeping brackets in the task and quotes in the name', () => {
    expect(parseSubagentNote(`[sub-agent "The "fast" one" (${id}) finished: Count [all] files]\nFound 3.\nDone.`)).toEqual({
      kind: 'report',
      name: 'The "fast" one',
      id,
      outcome: 'finished',
      task: 'Count [all] files',
      body: 'Found 3.\nDone.',
    })
    expect(parseSubagentNote(`[sub-agent "Scout" (${id}) failed: Build]\nNo key`)?.kind).toBe('report')
  })

  test('reads messages both ways', () => {
    expect(
      parseSubagentNote(`[message from sub-agent "Scout" (${id}). Answer with message_subagent.]\nHidden ones too?`),
    ).toEqual({ kind: 'from-subagent', name: 'Scout', id, body: 'Hidden ones too?' })
    expect(parseSubagentNote('[message from your parent agent "Boss"]\nYes.')).toEqual({
      kind: 'from-parent',
      name: 'Boss',
      body: 'Yes.',
    })
  })

  test('reads model fallback warnings and keeps the task', () => {
    expect(parseSubagentNote('[model fallback: The sub-agent model openai/gpt-5 is unavailable (Connect OpenAI in Providers first.), so it runs on anthropic/claude-sonnet-5-5 instead.]\nCount [all] files')).toEqual({
      kind: 'model-fallback',
      warning:
        'The sub-agent model openai/gpt-5 is unavailable (Connect OpenAI in Providers first.), so it runs on anthropic/claude-sonnet-5-5 instead.',
      body: 'Count [all] files',
    })
  })

  test('leaves other messages alone', () => {
    expect(parseSubagentNote('hello')).toBeNull()
    expect(parseSubagentNote('[sub-agent "x" (not-an-id) finished: t]\nbody')).toBeNull()
    expect(parseSubagentNote(`[message from agent "Scout" (${id}). To reply, call send_message with to: "${id}".]\nhi`)).toBeNull()
  })
})

describe('spawnedId', () => {
  test('finds the id in a pi tool result', () => {
    expect(spawnedId({ content: [{ type: 'text', text: JSON.stringify({ id }) }], details: { id } })).toBe(id)
    expect(spawnedId({ content: [{ type: 'text', text: JSON.stringify({ id, name: 'x' }, null, 2) }] })).toBe(id)
    expect(spawnedId(JSON.stringify({ id }))).toBe(id)
    expect(spawnedId(undefined)).toBeNull()
    expect(spawnedId('Running…')).toBeNull()
  })
})
