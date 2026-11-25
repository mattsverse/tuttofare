import { describe, expect, test } from 'bun:test'
import { isProblem, problemMessage } from './index'

describe('problemMessage', () => {
  test('prefers the server detail', () => {
    const problem = { status: 400, code: 'invalid_email', title: 'Bad Request', detail: 'Enter a valid email address.' }
    expect(isProblem(problem)).toBe(true)
    expect(problemMessage(problem)).toBe('Enter a valid email address.')
  })

  test('falls back to the title, then the fallback', () => {
    expect(problemMessage({ status: 401, code: 'authentication_required', title: 'Unauthorized' })).toBe('Unauthorized')
    expect(problemMessage('weird')).toBe('Something went wrong.')
  })
})
