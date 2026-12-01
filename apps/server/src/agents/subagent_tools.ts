// Written by Tuttofare to <home>/.pi/agent/extensions/tuttofare-subagents.ts on every start of an
// agent that may have sub-agents; edits are overwritten. Tools to start sub-agents, follow them,
// message them and stop them. Calls reach Tuttofare as `editor` dialogs titled "tuttofare:tool",
// which Tuttofare answers itself (apps/server/src/agents/tools.rs and subagents.rs).
import type { ExtensionAPI } from '@earendil-works/pi-coding-agent'
import { type Static, type TObject, Type } from 'typebox'

const CALL_TITLE = 'tuttofare:tool'

interface DialogContext {
  ui: { editor(title: string, prefill?: string): Promise<string | undefined> }
}

async function callTuttofare(ctx: DialogContext, tool: string, params: unknown): Promise<unknown> {
  const reply = await ctx.ui.editor(CALL_TITLE, JSON.stringify({ tool, params }))
  if (!reply) throw new Error('Tuttofare did not answer. Try again later.')
  const answer = JSON.parse(reply) as { ok: true; result: unknown } | { ok: false; error: string }
  if (!answer.ok) throw new Error(answer.error)
  return answer.result
}

const SubagentId = Type.String({ description: 'The sub-agent id from spawn_subagent or list_subagents' })

export default function tuttofareSubagents(pi: ExtensionAPI) {
  function tool<P extends TObject>(spec: {
    name: string
    label: string
    description: string
    promptGuidelines?: string[]
    parameters: P
  }) {
    pi.registerTool({
      ...spec,
      async execute(_toolCallId, params: Static<P>, _signal, _onUpdate, ctx) {
        const result = await callTuttofare(ctx, spec.name, params)
        return { content: [{ type: 'text', text: JSON.stringify(result, null, 2) }], details: result }
      },
    })
  }

  tool({
    name: 'spawn_subagent',
    label: 'Start sub-agent',
    description:
      'Start a sub-agent: a helper with its own conversation that works on one task in the background while you continue. By default it shares your working directory and computer; with computer: "separate" it works only on a fresh computer of its own (like yours, or the default one), through the computer tools, deleted with it. Either way it uses your instructions, connectors and network access. It runs on the model you pass, else the sub-agent model the person set for you, else yours. This returns at once with its id; its report arrives later as a message headed "[sub-agent … finished: …]". The person can watch and join its conversation. A sub-agent that finished is deleted 10 minutes after its report unless you message it before then.',
    promptGuidelines: [
      'Use spawn_subagent for self-contained work that would keep you busy for long, such as research, a long build or a broad search, or to do several independent things at once.',
      'Do simple or quick work yourself instead of starting a sub-agent.',
      "Write the sub-agent's prompt so it stands alone: it cannot see your conversation. Say what to do, where, and what its report should contain.",
      'Do not wait in a loop or poll list_subagents for a report: keep working, or end your turn; reports arrive as messages.',
      "Do not give two sub-agents work on the same files at once: they share your working directory.",
      'Use computer: "separate" only for work that needs isolation from your files and computer, such as installing or running untrusted code. You can have at most 3 sub-agents on a separate computer at once, stopped ones included.',
      'A sub-agent on a separate computer cannot see your files: put what it needs in its prompt, or tell it where to fetch it (git clone, a URL, a connector).',
      'A sub-agent on a separate computer hands back files through /root/outputs on its computer: each report copies that folder to subagents/<name>-<short id>/ in your working directory, replacing the previous copy, and says where. Ask it to put its results there.',
      'For follow-up work on a finished task more than 10 minutes later, start a new sub-agent: the old one is gone.',
    ],
    parameters: Type.Object({
      task: Type.String({
        description: 'What it is for, in one short line the person sees, such as "Find flaky tests in api/"',
        maxLength: 200,
      }),
      prompt: Type.String({ description: 'Its full instructions: everything it needs to know', minLength: 1 }),
      name: Type.Optional(Type.String({ description: 'A short name. Defaults to the task.', maxLength: 100 })),
      model: Type.Optional(
        Type.String({ description: "provider/model-id, such as a faster model for simple work. Defaults to the person's sub-agent model, or yours." }),
      ),
      computer: Type.Optional(
        Type.Union([Type.Literal('shared'), Type.Literal('separate')], {
          description:
            '"shared" (the default) uses your working directory and computer; "separate" gives it a fresh computer of its own to work on, deleted with it',
        }),
      ),
    }),
  })

  tool({
    name: 'list_subagents',
    label: 'List sub-agents',
    description:
      'List your sub-agents: id, name, task, state (working, done, failed or cancelled), whether they are running and busy, whether they wait for the person to answer their question (waiting_for_person; the person answers them directly), and their last report.',
    parameters: Type.Object({}),
  })

  tool({
    name: 'message_subagent',
    label: 'Message sub-agent',
    description:
      'Send a message to one of your sub-agents: an answer to its question, a correction, or a follow-up task. It starts again if it was stopped. Its next report arrives as a message. With urgent, it reads the message after its current step instead of after all its current work.',
    promptGuidelines: [
      'Use message_subagent with urgent: true to redirect a sub-agent that is going the wrong way.',
      'Do not message a sub-agent just to acknowledge or thank it.',
    ],
    parameters: Type.Object({
      id: SubagentId,
      message: Type.String({ minLength: 1 }),
      urgent: Type.Optional(Type.Boolean({ description: 'Defaults to false' })),
    }),
  })

  tool({
    name: 'stop_subagent',
    label: 'Stop sub-agent',
    description:
      'Stop one of your sub-agents, for example when its work is no longer needed. It keeps its conversation, and message_subagent starts it again.',
    parameters: Type.Object({ id: SubagentId }),
  })
}
