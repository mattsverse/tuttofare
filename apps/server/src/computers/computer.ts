// Written by Tuttofare to <home>/.pi/agent/extensions/tuttofare-computer.ts on every start of an
// agent that has a computer; edits are overwritten. Tools for the agent's own Linux box. Each call
// travels to Tuttofare as an `editor` dialog titled "tuttofare:tool", which Tuttofare answers
// itself (apps/server/src/agents/tools.rs); no person sees it.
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

interface RunResult {
  exit_code: number | null
  stdout: string
  stderr: string
  timed_out: boolean
  truncated: boolean
}

function formatRun(result: RunResult): string {
  const parts: string[] = []
  if (result.stdout) parts.push(result.stdout.trimEnd())
  if (result.stderr) parts.push(`[stderr]\n${result.stderr.trimEnd()}`)
  const notes = [`exit code ${result.exit_code ?? 'none (killed)'}`]
  if (result.timed_out) notes.push('timed out')
  if (result.truncated) notes.push('output cut to its last 64 KiB')
  parts.push(`[${notes.join(', ')}]`)
  return parts.join('\n\n')
}

export default function tuttofareComputer(pi: ExtensionAPI) {
  function tool<P extends TObject>(spec: {
    name: string
    label: string
    description: string
    promptGuidelines?: string[]
    parameters: P
    format?: (result: unknown) => string
  }) {
    const { format, ...definition } = spec
    pi.registerTool({
      ...definition,
      async execute(_toolCallId, params: Static<P>, _signal, _onUpdate, ctx) {
        const result = await callTuttofare(ctx, spec.name, params)
        const text = format ? format(result) : JSON.stringify(result, null, 2)
        return { content: [{ type: 'text', text }], details: result }
      },
    })
  }

  tool({
    name: 'computer_run',
    label: 'Run on computer',
    description:
      'Run a shell command (bash when installed, otherwise sh) on your own Linux computer, as root in /root. ' +
      'The computer is separate from the machine your other tools work on: install packages, run servers, browse ' +
      'the network or keep long-lived files there. It wakes up by itself when you use it and goes to sleep when ' +
      'idle; sleeping keeps its files but stops running programs. Output is cut to its last 64 KiB per stream.',
    promptGuidelines: [
      'Use computer_run for work that needs a real Linux machine: installing packages, running programs, tests or servers.',
      'Programs started in the background on your computer stop when it goes to sleep; files in /root are kept.',
    ],
    parameters: Type.Object({
      command: Type.String({ description: 'The shell command to run' }),
      timeout_seconds: Type.Optional(
        Type.Integer({ minimum: 1, maximum: 1800, description: 'Stop the command after this long. Defaults to 120.' }),
      ),
    }),
    format: (result) => formatRun(result as RunResult),
  })

  tool({
    name: 'computer_read_file',
    label: 'Read computer file',
    description: 'Read a text file on your Linux computer, up to 256 KiB. Relative paths start in /root.',
    parameters: Type.Object({ path: Type.String() }),
    format: (result) => {
      const file = result as { content: string; truncated: boolean }
      return file.truncated ? `${file.content}\n\n[file cut to its first 256 KiB]` : file.content
    },
  })

  tool({
    name: 'computer_write_file',
    label: 'Write computer file',
    description:
      'Write a text file on your Linux computer, replacing it if it exists and creating its directory. Up to 1 MiB. Relative paths start in /root.',
    parameters: Type.Object({ path: Type.String(), content: Type.String() }),
  })

  tool({
    name: 'computer_sleep',
    label: 'Put computer to sleep',
    description:
      'Put your Linux computer to sleep now, when you are done with it for a while. It wakes by itself on next use. Running programs stop; files are kept.',
    parameters: Type.Object({}),
  })
}
