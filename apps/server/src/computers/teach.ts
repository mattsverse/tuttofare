// Written by Tuttofare to <home>/.pi/agent/extensions/tuttofare-teach.ts on every start of an agent
// a person can teach by showing it a task on its computer's screen; edits are overwritten. After
// such a demonstration the agent writes the task up as a skill with propose_skill, which shows the
// person a draft to edit and save. The call travels to Tuttofare as an `editor` dialog titled
// "tuttofare:tool" (apps/server/src/agents/tools.rs).
import type { ExtensionAPI } from '@earendil-works/pi-coding-agent'
import { Type } from 'typebox'

const CALL_TITLE = 'tuttofare:tool'

interface DialogContext {
  ui: { editor(title: string, prefill?: string): Promise<string | undefined> }
}

export default function tuttofareTeach(pi: ExtensionAPI) {
  pi.registerTool({
    name: 'propose_skill',
    label: 'Propose skill',
    description:
      'Propose a skill written up from a task a person showed you on your screen. The person sees it as a draft to edit, then save (it is turned on for you) or discard. Nothing is saved until they do.',
    promptGuidelines: [
      'Use propose_skill, not save_skill, for a task a person showed you: they check the write-up before it is saved.',
    ],
    parameters: Type.Object({
      name: Type.String({
        description: 'Lowercase letters, digits and single hyphens, up to 64 characters, such as "file-expense-report"',
        maxLength: 64,
      }),
      description: Type.String({
        description: 'What the skill does and when to use it. This decides when it gets loaded.',
        maxLength: 1024,
      }),
      body: Type.String({
        description:
          'The steps in Markdown, without front matter. Name what to click by what it says on screen, not by coordinates. Write {{placeholders}} for values that change from one run to the next, and for anything secret.',
      }),
    }),
    async execute(_toolCallId, params, _signal, _onUpdate, ctx: DialogContext) {
      const reply = await ctx.ui.editor(CALL_TITLE, JSON.stringify({ tool: 'propose_skill', params }))
      if (!reply) throw new Error('Tuttofare did not answer. Try again later.')
      const answer = JSON.parse(reply) as { ok: true; result: { note: string } } | { ok: false; error: string }
      if (!answer.ok) throw new Error(answer.error)
      return { content: [{ type: 'text', text: answer.result.note }], details: answer.result }
    },
  })
}
