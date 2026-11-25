// Written by Tuttofare to <home>/.pi/agent/extensions/tuttofare-ask-user.ts on every start; edits
// are overwritten. The question reaches the web app as `status.pending_input` (pi's RPC dialog
// protocol), and the run waits until someone answers or the run is stopped.
import type { ExtensionAPI } from '@earendil-works/pi-coding-agent'
import { Type } from 'typebox'

export default function askUser(pi: ExtensionAPI) {
  pi.registerTool({
    name: 'ask_user',
    label: 'Ask user',
    description:
      'Ask the person who runs this agent a question and wait for their answer. With options, they pick one; without, they type a reply.',
    promptSnippet: 'Ask the person a question and wait for their answer',
    promptGuidelines: [
      'Use ask_user only when you cannot continue without a decision or information from the person. Do not use ask_user for progress updates or to say you are done.',
    ],
    parameters: Type.Object({
      question: Type.String({ description: 'The question, in one or two sentences' }),
      options: Type.Optional(
        Type.Array(Type.String(), { description: 'Answers to choose from. Leave out for a free-text answer.' }),
      ),
    }),
    async execute(_toolCallId, params, signal, _onUpdate, ctx) {
      const options = params.options ?? []
      const answer =
        options.length > 0
          ? await ctx.ui.select(params.question, options, { signal })
          : await ctx.ui.input(params.question, undefined, { signal })
      if (answer === undefined || answer === '') {
        return {
          content: [{ type: 'text', text: 'The person dismissed the question without answering.' }],
          details: { answer: null },
        }
      }
      return { content: [{ type: 'text', text: answer }], details: { answer } }
    },
  })
}
