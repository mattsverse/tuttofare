import { describe, expect, test } from 'bun:test'
import { formatOutput } from './chat'

describe('formatOutput', () => {
  test('shows objects as indented JSON', () => {
    expect(formatOutput({ id: 't1', watch: { fields: ['id'] } })).toBe(
      '{\n  "id": "t1",\n  "watch": {\n    "fields": [\n      "id"\n    ]\n  }\n}',
    )
  })

  test('shows the text of a pi tool result', () => {
    expect(formatOutput({ content: [{ type: 'text', text: '{"ok":true}' }], details: {} })).toBe('{\n  "ok": true\n}')
  })

  test('keeps plain text and empty output', () => {
    expect(formatOutput('hello {world}')).toBe('hello {world}')
    expect(formatOutput(undefined)).toBe('')
    expect(formatOutput(42)).toBe('42')
  })
})
