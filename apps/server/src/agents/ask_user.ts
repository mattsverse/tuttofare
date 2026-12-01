// Written by Tuttofare to <home>/.pi/agent/extensions/tuttofare-ask-user.ts on every start; edits
// are overwritten. The question reaches the web app as `status.pending_input` (pi's RPC dialog
// protocol), and the run waits until someone answers or the run is stopped.
//
// Without a `type` the question is one of pi's own dialogs (a select or a text input) and the
// answer comes back as plain text, as it always has. With a `type` it travels as an `editor`
// dialog titled "tuttofare:ask" whose prefill is the question as JSON; Tuttofare shows it, checks
// the answer and replies with the JSON result the agent gets (apps/server/src/agents/supervisor.rs).
// With `questions` the prefill is {"questions": [...]}, a form of typed questions answered together.
import type { ExtensionAPI } from '@earendil-works/pi-coding-agent'
import { type Static, Type } from 'typebox'

const ASK_TITLE = 'tuttofare:ask'
const DISMISSED = 'The person dismissed the question without answering.'
const MAX_QUESTIONS = 10

const AskType = Type.Union([Type.Literal('text'), Type.Literal('confirm'), Type.Literal('choice'), Type.Literal('multi_choice')], {
  description: 'The kind of answer you need. See the tool description.',
})
const Options = Type.Array(Type.String(), {
  description: 'Answers to choose from, for "choice" and "multi_choice" (or without a type). Leave out otherwise.',
})
const AllowOther = Type.Boolean({
  description: 'confirm, choice and multi_choice: let the person add a note or answer in their own words. Off by default.',
})
const YesLabel = Type.String({ description: 'confirm only: the label of the "yes" button. Defaults to "Yes".' })
const NoLabel = Type.String({ description: 'confirm only: the label of the "no" button. Defaults to "No".' })

const Question = Type.Object({
  question: Type.String({ description: 'The question, in one or two sentences' }),
  type: Type.Optional(AskType),
  options: Type.Optional(Options),
  allow_other: Type.Optional(AllowOther),
  yes_label: Type.Optional(YesLabel),
  no_label: Type.Optional(NoLabel),
})
type Question = Static<typeof Question>
type AskKind = 'text' | 'confirm' | 'choice' | 'multi_choice'

/** The typed question Tuttofare shows, checked: a choice needs options. */
function typed(params: Question, type: AskKind) {
  const choices = [...new Set((params.options ?? []).map((option) => option.trim()).filter(Boolean))]
  if ((type === 'choice' || type === 'multi_choice') && choices.length === 0) {
    throw new Error(`A "${type}" question needs at least one option.`)
  }
  return {
    type,
    question: params.question,
    options: type === 'choice' || type === 'multi_choice' ? choices : [],
    allow_other: type !== 'text' && params.allow_other === true,
    yes_label: type === 'confirm' ? params.yes_label?.trim() || 'Yes' : undefined,
    no_label: type === 'confirm' ? params.no_label?.trim() || 'No' : undefined,
  }
}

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
      `To ask several questions at once, pass \`questions\` (1 to ${MAX_QUESTIONS}) instead of \`question\`: each item takes the same fields (question, type, options, allow_other, yes_label, no_label), and an item without a type is a "text" question. The person answers them all in one form and you get {"answers": [...]}, one entry per question in order, each shaped as above; {"cancelled": true} if they dismiss the form.`,
    ].join('\n'),
    promptSnippet: 'Ask the person a question and wait for their answer',
    promptGuidelines: [
      'Use ask_user only when you cannot continue without a decision or information from the person. Do not use ask_user for progress updates or to say you are done.',
      `When you have several related questions (e.g. a grilling round), ask them together in one ask_user call with \`questions\` (up to ${MAX_QUESTIONS}; split bigger rounds). Use a single \`question\` when you only have one. Prefer "confirm" for yes or no questions, "choice" or "multi_choice" when the answers are known, and "text" for open questions.`,
    ],
    parameters: Type.Object({
      question: Type.Optional(Type.String({ description: 'The question, in one or two sentences. Leave out when you pass `questions`.' })),
      type: Type.Optional(AskType),
      options: Type.Optional(Options),
      allow_other: Type.Optional(AllowOther),
      yes_label: Type.Optional(YesLabel),
      no_label: Type.Optional(NoLabel),
      questions: Type.Optional(
        Type.Array(Question, {
          description: `Several questions answered in one form, 1 to ${MAX_QUESTIONS}, instead of \`question\`. Each takes the single-question fields; without a type it is "text".`,
        }),
      ),
    }),
    async execute(_toolCallId, params, signal, _onUpdate, ctx) {
      /** Opens Tuttofare's dialog with `prefill` and waits for its reply (empty when dismissed). */
      async function ask(prefill: string): Promise<string | undefined> {
        // The dialog cannot be cancelled, so stop waiting for it on an abort. Tuttofare withdraws
        // the question when the run settles.
        let stop = () => {}
        const aborted = new Promise<never>((_resolve, reject) => {
          stop = () => reject(new Error('Stopped before the person answered.'))
          if (signal?.aborted) stop()
          else signal?.addEventListener('abort', stop, { once: true })
        })
        try {
          return await Promise.race([ctx.ui.editor(ASK_TITLE, prefill), aborted])
        } finally {
          // The signal outlives this call (one per run): leave no listener behind on it.
          signal?.removeEventListener('abort', stop)
        }
      }

      if (params.questions !== undefined && params.question !== undefined) {
        throw new Error('Pass either `question` or `questions`, not both.')
      }
      if (params.questions !== undefined) {
        if (params.questions.length === 0 || params.questions.length > MAX_QUESTIONS) {
          throw new Error(`\`questions\` takes 1 to ${MAX_QUESTIONS} questions; split bigger rounds into several calls.`)
        }
        const form = { questions: params.questions.map((question) => typed(question, question.type ?? 'text')) }
        const reply = await ask(JSON.stringify(form))
        const result = reply ? (JSON.parse(reply) as Record<string, unknown>) : { cancelled: true }
        return { content: [{ type: 'text', text: JSON.stringify(result) }], details: result }
      }
      if (params.question === undefined) throw new Error('Pass `question`, or `questions` for several.')
      const question = { ...params, question: params.question }
      const options = params.options ?? []
      if (params.type === undefined) {
        const answer =
          options.length > 0
            ? await ctx.ui.select(question.question, options, { signal })
            : await ctx.ui.input(question.question, undefined, { signal })
        if (answer === undefined || answer === '') {
          return { content: [{ type: 'text', text: DISMISSED }], details: { answer: null } }
        }
        return { content: [{ type: 'text', text: answer }], details: { answer } }
      }

      const reply = await ask(JSON.stringify(typed(question, params.type)))
      if (!reply) return { content: [{ type: 'text', text: DISMISSED }], details: { answer: null } }
      return { content: [{ type: 'text', text: reply }], details: JSON.parse(reply) as Record<string, unknown> }
    },
  })
}
