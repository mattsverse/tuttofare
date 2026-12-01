import type { InputRequest } from '@tuttofare/api'
import type { InputPayload } from './agui'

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
