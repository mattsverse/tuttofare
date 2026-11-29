import { describe, expect, test } from 'bun:test'
import type { StreamChunk } from '@tanstack/ai/client'
import { EventType, readInterruptBinding, StreamProcessor } from '@tanstack/ai/client'
import conversation from './fixtures/agui-conversation.json'
import { adaptChunk, chunkContext, inputRequestOf } from './agui'

// Written by the server's `agents::agui` tests: a message, a question, the answer, and the
// snapshot pi's history becomes at the end.
// oxlint-disable-next-line typescript/no-unsafe-type-assertion
const events = conversation as unknown as StreamChunk[]

describe('the server stream through TanStack AI', () => {
  test('streams live, raises the question, and ends on pi’s history', () => {
    const processor = new StreamProcessor()
    const snapshotAt = events.findIndex((chunk) => chunk.type === EventType.MESSAGES_SNAPSHOT)
    for (const chunk of events.slice(0, snapshotAt)) processor.processChunk(chunk)
    // Live: the user message under the sender's id, thinking and the answered tool call, the reply.
    const live = processor.getMessages()
    expect(live.map((message) => message.id)).toEqual(['msg-a', 'live-1', 'live-2'])
    expect(live[1].parts).toMatchObject([
      { type: 'thinking', content: 'ask first' },
      { type: 'tool-call', id: 'c1', name: 'ask_user', state: 'complete', output: 'Yes' },
      { type: 'tool-result', toolCallId: 'c1', content: 'Yes' },
    ])
    expect(live[2].parts).toEqual([{ type: 'text', content: 'Deployed.' }])

    for (const chunk of events.slice(snapshotAt)) processor.processChunk(chunk)
    const messages = processor.getMessages()
    // The snapshot has the same shape and keeps the live ids, so nothing on screen is replaced:
    // reasoning joins the assistant message after it, and the tool result joins its call.
    expect(messages.map((message) => message.id)).toEqual(['msg-a', 'live-1', 'live-2'])
    expect(messages[0].parts).toEqual([{ type: 'text', content: 'deploy' }])
    expect(messages[1].parts).toMatchObject([
      { type: 'thinking', content: 'ask first' },
      { type: 'tool-call', id: 'c1', state: 'complete', output: 'Yes' },
      { type: 'tool-result', toolCallId: 'c1', content: 'Yes' },
    ])
    expect(messages[2].parts).toEqual([{ type: 'text', content: 'Deployed.' }])
  })
})

describe('adaptChunk', () => {
  test('drops the echo of messages this tab sent', () => {
    const context = chunkContext()
    context.sent.add('msg-a')
    const kept = events.map((chunk) => adaptChunk(chunk, context)).filter((chunk) => chunk !== null)
    const userStarts = kept.filter((chunk) => chunk.type === EventType.TEXT_MESSAGE_START && chunk.role === 'user')
    expect(userStarts).toEqual([])
    expect(context.sent.size).toBe(0)
  })

  test('binds interrupts to the run they ended', () => {
    const context = chunkContext()
    const finished = events
      .map((chunk) => adaptChunk(chunk, context))
      .find((chunk) => chunk?.type === EventType.RUN_FINISHED && chunk.outcome?.type === 'interrupt')
    if (finished?.type !== EventType.RUN_FINISHED || finished.outcome?.type !== 'interrupt') throw new Error('no interrupt')
    const interrupt = finished.outcome.interrupts[0]
    expect(readInterruptBinding(interrupt)).toEqual({
      v: 1,
      kind: 'generic',
      interruptId: 'ui-1',
      interruptedRunId: 'run-a',
      generation: 0,
    })
    expect(inputRequestOf(interrupt)).toMatchObject({ id: 'ui-1', kind: 'select', options: ['Yes', 'Later'] })
  })
})
