// Written by Tuttofare to <home>/.pi/agent/extensions/tuttofare-skills.ts on every start; edits are
// overwritten. Two jobs:
//
// - Reload: Tuttofare rewrites ~/.pi/agent/skills or ~/.pi/agent/mcp.json when the agent's skills
//   or connectors change, then sends the reload command so pi lists the new skills and connects to
//   the new servers. pi cannot reload during a run, so a busy agent reloads once it settles.
// - Confirmation: pi loads a skill by reading its SKILL.md. Before that read, Tuttofare asks a
//   person (Allow, Always allow, Deny) unless the skill is always allowed. An allowed skill is not
//   asked about again until the run settles. The question travels like the tools in tools.ts: an
//   `editor` dialog titled "tuttofare:tool" that Tuttofare answers itself
//   (apps/server/src/agents/tools.rs) once the person has.
import { homedir } from 'node:os'
import { join, resolve, sep } from 'node:path'
import { fileURLToPath } from 'node:url'
import { type ExtensionAPI, isToolCallEventType } from '@earendil-works/pi-coding-agent'

const COMMAND = 'tuttofare-reload'
const CALL_TITLE = 'tuttofare:tool'
const SKILLS_DIR = join(homedir(), '.pi', 'agent', 'skills')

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

/** The skill whose SKILL.md `path` is, if it is one of Tuttofare's. Takes the forms pi's `read` takes. */
function skillOf(raw: string, cwd: string): string | undefined {
  let path = raw.startsWith('@') ? raw.slice(1) : raw
  if (path.startsWith('file://')) {
    try {
      path = fileURLToPath(path)
    } catch {
      return undefined
    }
  }
  const expanded = path === '~' || path.startsWith(`~${sep}`) ? join(homedir(), path.slice(1)) : path
  const full = resolve(cwd, expanded)
  if (!full.startsWith(SKILLS_DIR + sep)) return undefined
  const [name, file, ...rest] = full.slice(SKILLS_DIR.length + 1).split(sep)
  return file === 'SKILL.md' && rest.length === 0 ? name : undefined
}

export default function tuttofareSkills(pi: ExtensionAPI) {
  let reloadPending = false
  /** Skills a person allowed for the current run. */
  const allowed = new Set<string>()

  pi.registerCommand(COMMAND, {
    description: 'Read the skills and connectors Tuttofare gives this agent again',
    handler: async (_args, ctx) => {
      if (!ctx.isIdle()) {
        reloadPending = true
        return
      }
      reloadPending = false
      await ctx.reload()
    },
  })

  pi.on('tool_call', async (event, ctx) => {
    if (!isToolCallEventType('read', event)) return
    const name = skillOf(event.input.path, ctx.cwd)
    if (name === undefined || allowed.has(name)) return
    try {
      const answer = (await callTuttofare(ctx, 'request_skill_use', { name })) as { allowed: boolean }
      if (answer.allowed) {
        allowed.add(name)
        return
      }
      return { block: true, reason: `The person did not allow the skill "${name}". Continue without it.` }
    } catch (error) {
      return { block: true, reason: error instanceof Error ? error.message : String(error) }
    }
  })

  pi.on('agent_settled', () => {
    allowed.clear()
    if (!reloadPending) return
    reloadPending = false
    // Sent from agent_settled, the command runs once every settled handler is done, while idle.
    pi.sendUserMessage(`/${COMMAND}`, { expandPromptTemplates: true })
  })
}
