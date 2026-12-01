// Written by Tuttofare to <home>/.pi/agent/extensions/tuttofare-parent.ts on every start of a
// sub-agent; edits are overwritten. Its one tool messages the agent that started it. Calls reach
// Tuttofare as `editor` dialogs titled "tuttofare:tool", which Tuttofare answers itself
// (apps/server/src/agents/tools.rs and subagents.rs).
import type { ExtensionAPI } from '@earendil-works/pi-coding-agent'
import { Type } from 'typebox'

const CALL_TITLE = 'tuttofare:tool'

export default function tuttofareParent(pi: ExtensionAPI) {
  pi.registerTool({
    name: 'message_parent',
    label: 'Message parent',
    description:
      'Send a message to the agent that started you: a question you cannot continue without, or news it needs before your report. Its answer arrives later as a new message. Your final message is sent to it automatically, so do not use this to report that you are done.',
    promptGuidelines: [
      'If you need a decision from the agent that started you, call message_parent with the question and end your turn; do not guess on anything that matters. Ask the person with ask_user only for what the person alone can decide.',
    ],
    parameters: Type.Object({ message: Type.String({ minLength: 1 }) }),
    async execute(_toolCallId, params, _signal, _onUpdate, ctx) {
      const reply = await ctx.ui.editor(CALL_TITLE, JSON.stringify({ tool: 'message_parent', params }))
      if (!reply) throw new Error('Tuttofare did not answer. Try again later.')
      const answer = JSON.parse(reply) as { ok: true; result: unknown } | { ok: false; error: string }
      if (!answer.ok) throw new Error(answer.error)
      return { content: [{ type: 'text', text: JSON.stringify(answer.result) }], details: answer.result }
    },
  })
}
