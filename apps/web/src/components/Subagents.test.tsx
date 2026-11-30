import { expect, test } from 'bun:test'
import { renderToString } from 'react-dom/server'
import { SubagentNoteCard } from '@/components/Subagents'
import { parseSubagentNote } from '@/lib/subagents'

test('a model fallback shows its warning above the task', () => {
  const note = parseSubagentNote(
    '[model fallback: The sub-agent model openai/gpt-5 is unavailable (Connect OpenAI in Providers first.), so it runs on anthropic/claude-sonnet-5-5 instead.]\nCount the files.',
  )
  expect(note?.kind).toBe('model-fallback')
  if (!note) return
  const html = renderToString(<SubagentNoteCard note={note} />)
  expect(html).toContain('text-destructive">The sub-agent model openai/gpt-5 is unavailable')
  expect(html).toContain('border-destructive/30')
  expect(html).not.toContain('[model fallback')
})
