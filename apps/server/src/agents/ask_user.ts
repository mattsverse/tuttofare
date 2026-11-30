// Written by Tuttofare to <home>/.pi/agent/extensions/tuttofare-ask-user.ts on every start; edits
// are overwritten. The question reaches the web app as `status.pending_input` (pi's RPC dialog
// protocol), and the run waits until someone answers or the run is stopped.
//
// Without a `type` the question is one of pi's own dialogs (a select or a text input) and the
// answer comes back as plain text, as it always has. With a `type` it travels as an `editor`
// dialog titled "tuttofare:ask" whose prefill is the question as JSON; Tuttofare shows it, checks
// the answer and replies with the JSON result the agent gets (apps/server/src/agents/supervisor.rs).
import type { ExtensionAPI } from '@earendil-works/pi-coding-agent'
import { Type } from 'typebox'

const ASK_TITLE = 'tuttofare:ask'
const DISMISSED = 'The person dismissed the question without answering.'

export default function askUser(pi: ExtensionAPI) {
  pi.registerTool({
    name: 'ask_user',
    label: 'Ask user',
    description: [
      'Ask the person who runs this agent a question and wait for their answer. Pick a `type`:',
      '- "confirm": a yes or no, such as an approval. Optional `yes_label` / `no_label` (e.g. "Approve" / "Reject"). Returns {"answer": "yes"|"no"}.',
      '- "choice": pick exactly one of `options`. Returns {"selected": ["…"]}.',
      '- "multi_choice": tick one or more of `options`. Returns {"selected": ["…", …]}.',
      '- "text": a free-text reply, which may span several lines. Returns {"answer": "…"}.',
      'With `allow_other` (confirm, choice and multi_choice), the person may add a note, returned as "note", or answer in their own words instead, returned as {"answer": "…"}.',
      'Without `type`, the person picks one of `options` (or types one line without them) and you get their answer as plain text.',
    ].join('\n'),
    promptSnippet: 'Ask the person a question and wait for their answer',
    promptGuidelines: [
      'Use ask_user only when you cannot continue without a decision or information from the person. Do not use ask_user for progress updates or to say you are done.',
      'Ask one question per ask_user call. Prefer "confirm" for yes or no questions, "choice" or "multi_choice" when the answers are known, and "text" for open questions.',
    ],
    parameters: Type.Object({
      question: Type.String({ description: 'The question, in one or two sentences' }),
      type: Type.Optional(
        Type.Union([Type.Literal('text'), Type.Literal('confirm'), Type.Literal('choice'), Type.Literal('multi_choice')], {
          description: 'The kind of answer you need. See the tool description.',
        }),
      ),
      options: Type.Optional(
        Type.Array(Type.String(), {
          description: 'Answers to choose from, for "choice" and "multi_choice" (or without a type). Leave out otherwise.',
        }),
      ),
      allow_other: Type.Optional(
        Type.Boolean({
          description: 'confirm, choice and multi_choice: let the person add a note or answer in their own words. Off by default.',
        }),
      ),
      yes_label: Type.Optional(Type.String({ description: 'confirm only: the label of the "yes" button. Defaults to "Yes".' })),
      no_label: Type.Optional(Type.String({ description: 'confirm only: the label of the "no" button. Defaults to "No".' })),
    }),
    async execute(_toolCallId, params, signal, _onUpdate, ctx) {
      const options = params.options ?? []
      if (params.type === undefined) {
        const answer =
          options.length > 0
            ? await ctx.ui.select(params.question, options, { signal })
            : await ctx.ui.input(params.question, undefined, { signal })
        if (answer === undefined || answer === '') {
          return { content: [{ type: 'text', text: DISMISSED }], details: { answer: null } }
        }
        return { content: [{ type: 'text', text: answer }], details: { answer } }
      }

      const choices = [...new Set(options.map((option) => option.trim()).filter(Boolean))]
      if ((params.type === 'choice' || params.type === 'multi_choice') && choices.length === 0) {
        throw new Error(`A "${params.type}" question needs at least one option.`)
      }
      const ask = {
        type: params.type,
        question: params.question,
        options: params.type === 'choice' || params.type === 'multi_choice' ? choices : [],
        allow_other: params.type !== 'text' && params.allow_other === true,
        yes_label: params.type === 'confirm' ? params.yes_label?.trim() || 'Yes' : undefined,
        no_label: params.type === 'confirm' ? params.no_label?.trim() || 'No' : undefined,
      }
      // The dialog cannot be cancelled, so stop waiting for it on an abort. Tuttofare withdraws
      // the question when the run settles.
      let stop = () => {}
      const aborted = new Promise<never>((_resolve, reject) => {
        stop = () => reject(new Error('Stopped before the person answered.'))
        if (signal?.aborted) stop()
        else signal?.addEventListener('abort', stop, { once: true })
      })
      let reply: string | undefined
      try {
        reply = await Promise.race([ctx.ui.editor(ASK_TITLE, JSON.stringify(ask)), aborted])
      } finally {
        // The signal outlives this call (one per run): leave no listener behind on it.
        signal?.removeEventListener('abort', stop)
      }
      if (!reply) return { content: [{ type: 'text', text: DISMISSED }], details: { answer: null } }
      return { content: [{ type: 'text', text: reply }], details: JSON.parse(reply) as Record<string, unknown> }
    },
  })
}
