import type { InputRequest } from '@tuttofare/api'
import type { FormAnswer, InputPayload } from './agui'

/** Tuttofare's own questions that need more than picking an option. */
export function isApproval(request: InputRequest): boolean {
  return request.fields.length > 0 || request.owners_only || Boolean(request.sign_in_connector_id)
}

/**
 * The labels of a question answered by one click on an option, in order, or `undefined` when it
 * needs more (several picks, a note, fields, text). A shortcut key may stand for each.
 */
export function oneClickOptions(request: InputRequest): string[] | undefined {
  if (request.allow_other) return undefined
  if (request.kind === 'confirm') return [request.options[0] ?? 'Yes', request.options[1] ?? 'No']
  if (request.kind === 'select' && !isApproval(request)) return request.options
  return undefined
}

/** The answer for picking option `index` of a confirm or a single select. */
export function pickPayload(request: InputRequest, index: number): InputPayload {
  if (request.kind === 'confirm') return { confirmed: index === 0 }
  // A typed question tells a pick from typed words; pi's own select takes the option as a value.
  const label = request.options[index] ?? ''
  return request.ask == null ? { value: label } : { selected: [label] }
}

/** One question of a form (`kind: 'form'`). */
export type FormQuestion = InputRequest['questions'][number]

/** What the person has given so far for one question of a form: the options picked (by index), and the text typed. */
export interface Draft {
  picked: readonly number[]
  text: string
}

export const emptyDraft: Draft = { picked: [], text: '' }

/** The answer one form question gets from `draft`, or `undefined` while it is not answered. */
export function draftAnswer(question: FormQuestion, draft: Draft): FormAnswer | undefined {
  const text = draft.text.trim() ? draft.text : ''
  if (question.ask === 'text') return text ? { value: text } : undefined
  const picked = draft.picked.filter((index) => index < question.options.length).toSorted((a, b) => a - b)
  const note = question.allow_other && text ? { note: text } : {}
  if (picked.length === 0) return question.allow_other && text ? { value: text } : undefined
  if (question.ask === 'confirm') return { confirmed: picked[0] === 0, ...note }
  if (question.ask === 'choice') return { selected: [question.options[picked[0] ?? 0] ?? ''], ...note }
  return { selected: picked.flatMap((index) => question.options[index] ?? []), ...note }
}

/** A form question as a question of its own, for the controls a single question uses. */
export function formQuestionRequest(request: InputRequest, question: FormQuestion): InputRequest {
  const kind = { text: 'editor', confirm: 'confirm', choice: 'select', multi_choice: 'multi_select' } as const
  return { ...request, kind: kind[question.ask], title: question.title, options: question.options, allow_other: question.allow_other, ask: question.ask, questions: [] }
}

/** How an answer reads in a review of the form. */
export function describeAnswer(question: FormQuestion, answer: FormAnswer): string {
  const main =
    answer.value ??
    (answer.confirmed === undefined ? (answer.selected ?? []).join(', ') : (question.options[answer.confirmed ? 0 : 1] ?? ''))
  return answer.note ? `${main} (${answer.note})` : main
}
