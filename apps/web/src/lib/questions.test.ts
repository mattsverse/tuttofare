import { expect, test } from 'bun:test'
import { type FormQuestion, describeAnswer, draftAnswer, emptyDraft } from './questions'

const confirm: FormQuestion = { ask: 'confirm', title: 'Ship it?', options: ['Approve', 'Reject'], allow_other: true }
const choice: FormQuestion = { ask: 'choice', title: 'Where?', options: ['eu', 'us'], allow_other: false }
const multi: FormQuestion = { ask: 'multi_choice', title: 'Who?', options: ['Ann', 'Bo', 'Cy'], allow_other: false }
const text: FormQuestion = { ask: 'text', title: 'Why?', options: [], allow_other: false }

test('a question without an answer is not ready', () => {
  for (const question of [confirm, choice, multi, text]) expect(draftAnswer(question, emptyDraft)).toBeUndefined()
  expect(draftAnswer(text, { picked: [], text: '  ' })).toBeUndefined()
  // Words count only where the question takes them.
  expect(draftAnswer(choice, { picked: [], text: 'mars' })).toBeUndefined()
})

test('answers take the shape of a typed question on its own', () => {
  expect(draftAnswer(confirm, { picked: [1], text: '' })).toEqual({ confirmed: false })
  expect(draftAnswer(confirm, { picked: [0], text: 'today' })).toEqual({ confirmed: true, note: 'today' })
  expect(draftAnswer(confirm, { picked: [], text: 'later' })).toEqual({ value: 'later' })
  expect(draftAnswer(choice, { picked: [1], text: '' })).toEqual({ selected: ['us'] })
  expect(draftAnswer(multi, { picked: [2, 0], text: '' })).toEqual({ selected: ['Ann', 'Cy'] })
  expect(draftAnswer(text, { picked: [], text: 'line\nline' })).toEqual({ value: 'line\nline' })
})

test('the review reads each answer', () => {
  expect(describeAnswer(confirm, { confirmed: false, note: 'not yet' })).toBe('Reject (not yet)')
  expect(describeAnswer(multi, { selected: ['Ann', 'Cy'] })).toBe('Ann, Cy')
  expect(describeAnswer(text, { value: 'because' })).toBe('because')
})
