import { expect, test } from 'bun:test'
import { answerFailed } from './agent-connection'

const problem = (code: string) => ({ type: 'about:blank', title: 'Conflict', status: 409, code })

test('an answer to a question already answered or expired is fine', () => {
  expect(answerFailed(undefined)).toBe(false)
  expect(answerFailed(problem('input_not_pending'))).toBe(false)
})

test('other refusals fail, so the question stays open', () => {
  expect(answerFailed(problem('control_taken'))).toBe(true)
  expect(answerFailed(problem('invalid_answer'))).toBe(true)
  expect(answerFailed(new Error('offline'))).toBe(true)
})
