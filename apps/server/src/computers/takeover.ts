// Written by Tuttofare to <home>/.pi/agent/extensions/tuttofare-takeover.ts on every start of an
// agent a person made whose computer has a screen; edits are overwritten. The call travels to
// Tuttofare as an `editor` dialog titled "tuttofare:tool" (apps/server/src/agents/tools.rs), which
// shows the request to people as `status.pending_input` and answers once someone hands the
// computer back or declines.
import type { ExtensionAPI } from '@earendil-works/pi-coding-agent'
import { Type } from 'typebox'

const CALL_TITLE = 'tuttofare:tool'

export default function tuttofareTakeover(pi: ExtensionAPI) {
  pi.registerTool({
    name: 'request_takeover',
    label: 'Ask a person to take over',
    description:
      "Ask a person to take control of your computer's screen and do something only they can: sign in, solve a " +
      'captcha, enter a one-time code, approve a payment, or show you how a task is done. Waits until they hand ' +
      'the computer back (with an optional note) or decline, for up to an hour.',
    promptSnippet: "Ask a person to take over your computer's screen",
    promptGuidelines: [
      'Use request_takeover when a step on your computer needs a person: credentials you do not have, captchas, two-factor codes, or a decision on screen. Say exactly what they should do and where.',
      'After a takeover, look at the screen again before you continue: the person may have changed it.',
    ],
    parameters: Type.Object({
      reason: Type.String({
        description: 'What the person should do on the screen, in one or two sentences',
      }),
    }),
    async execute(_toolCallId, params, signal, _onUpdate, ctx) {
      // The dialog cannot be cancelled, so stop waiting for it on an abort. Tuttofare withdraws
      // the request when the run settles.
      let stop = () => {}
      const aborted = new Promise<never>((_resolve, reject) => {
        stop = () => reject(new Error('Stopped before anyone took over.'))
        if (signal?.aborted) stop()
        else signal?.addEventListener('abort', stop, { once: true })
      })
      let reply: string | undefined
      try {
        reply = await Promise.race([
          ctx.ui.editor(CALL_TITLE, JSON.stringify({ tool: 'request_takeover', params })),
          aborted,
        ])
      } finally {
        // The signal outlives this call (one per run): leave no listener behind on it.
        signal?.removeEventListener('abort', stop)
      }
      if (!reply) throw new Error('Tuttofare did not answer. Try again later.')
      const answer = JSON.parse(reply) as
        | { ok: true; result: { outcome: string; message: string } }
        | { ok: false; error: string }
      if (!answer.ok) throw new Error(answer.error)
      return { content: [{ type: 'text', text: answer.result.message }], details: answer.result }
    },
  })
}
