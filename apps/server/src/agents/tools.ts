// Written by Tuttofare to <home>/.pi/agent/extensions/tuttofare-tools.ts on every start; edits are
// overwritten. Tools for the agent to manage itself (its description, its avatar, its schedules and
// its watches) and to message the other agents of its space.
// Each call travels to Tuttofare as an `editor` dialog titled "tuttofare:tool", which Tuttofare
// answers itself (apps/server/src/agents/tools.rs); no person sees it.
import type { ExtensionAPI } from '@earendil-works/pi-coding-agent'
import { type Static, type TObject, Type } from 'typebox'

const CALL_TITLE = 'tuttofare:tool'
// The same list as `AvatarStyle` in apps/server/src/agents/mod.rs.
const AVATAR_STYLES = [
  'bottts-neutral',
  'pixelbot',
  'voxel-bot',
  'thumbs',
  'notionists-neutral',
  'lorelei-neutral',
  'glass',
  'shapes',
] as const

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

const Cron = Type.String({
  description:
    '5-field cron: minute hour day-of-month month day-of-week. Days of the week by name, such as "0 9 * * Mon-Fri".',
})
const TimeZone = Type.String({ description: 'IANA time zone, such as "Europe/Rome". Defaults to UTC.' })
// The same as `WatchSource` in apps/server/src/triggers/watch.rs.
const WatchFields = {
  source: Type.Union([Type.Literal('files'), Type.Literal('url'), Type.Literal('command'), Type.Literal('tool')], {
    description:
      'files: files or folders on your computer (names, sizes, modification times). url: the body of an http(s) GET. command: what a shell command on your computer prints. tool: what one of your MCP tools answers.',
  }),
  target: Type.String({
    description:
      'files: absolute paths, one per line. url: the URL. command: the shell command. tool: the tool name as the server knows it, such as "list_files" (not the mcp__… name).',
  }),
  connector: Type.String({
    description: 'tool only: the connector slug, the middle part of your tool names mcp__<connector>__<tool>',
  }),
  arguments: Type.Record(Type.String(), Type.Unknown(), { description: 'tool only: the tool arguments' }),
  interval_minutes: Type.Integer({ minimum: 1, maximum: 10080, description: 'How often to check. Defaults to 15.' }),
  fields: Type.Array(Type.String(), {
    description:
      'For JSON results: only changes to these keys count, wherever they appear, such as ["id", "modifiedTime"]. Leave out to compare everything.',
  }),
}

export default function tuttofareTools(pi: ExtensionAPI) {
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
    name: 'get_profile',
    label: 'Get profile',
    description: 'Read your name, description and avatar as the person sees them in Tuttofare.',
    parameters: Type.Object({}),
  })

  tool({
    name: 'set_description',
    label: 'Set description',
    description:
      "Replace the short description shown next to your name: what you are for, in a sentence or two. The person sees it, and the other agents of your space read it to decide whether to message you. Up to 500 characters.",
    promptGuidelines: [
      'When the work you do changes for good, update your description with set_description.',
      'If your description is empty, write one with set_description so other agents know what you can help with.',
    ],
    parameters: Type.Object({ description: Type.String({ maxLength: 500 }) }),
  })

  tool({
    name: 'set_avatar',
    label: 'Set avatar',
    description:
      'Change your avatar. The style picks the kind of picture; the seed is any text, and each seed draws a different picture in that style.',
    parameters: Type.Object({
      style: Type.Optional(Type.Union(AVATAR_STYLES.map((style) => Type.Literal(style)))),
      seed: Type.Optional(Type.String({ minLength: 1, maxLength: 64 })),
    }),
  })

  tool({
    name: 'list_triggers',
    label: 'List triggers',
    description:
      'List your triggers: schedules that message you at set times, webhooks other services call, and watches that message you when something changes. Shows ids, next runs and last results.',
    parameters: Type.Object({}),
  })

  tool({
    name: 'create_schedule',
    label: 'Create schedule',
    description:
      'Message yourself on a schedule, for recurring work such as a morning digest. The message arrives like a chat message, with a header naming the schedule. Schedules are skipped while you are stopped.',
    promptGuidelines: [
      'Call list_triggers before create_schedule, and change an existing schedule rather than adding a duplicate.',
    ],
    parameters: Type.Object({
      name: Type.String({ description: 'A short name, such as "Morning digest"', maxLength: 100 }),
      message: Type.String({ description: 'What you will receive each time: instructions for your future self' }),
      schedule: Cron,
      timezone: Type.Optional(TimeZone),
      enabled: Type.Optional(Type.Boolean({ description: 'Defaults to true' })),
    }),
  })

  tool({
    name: 'update_schedule',
    label: 'Update schedule',
    description: 'Change one of your schedules. Leave out what stays the same. Webhooks can only be changed by the person.',
    parameters: Type.Object({
      id: Type.String({ description: 'The trigger id from list_triggers' }),
      name: Type.Optional(Type.String({ maxLength: 100 })),
      message: Type.Optional(Type.String()),
      schedule: Type.Optional(Cron),
      timezone: Type.Optional(TimeZone),
      enabled: Type.Optional(Type.Boolean()),
    }),
  })

  tool({
    name: 'delete_schedule',
    label: 'Delete schedule',
    description: 'Delete one of your schedules. Webhooks can only be deleted by the person.',
    parameters: Type.Object({ id: Type.String({ description: 'The trigger id from list_triggers' }) }),
  })

  tool({
    name: 'create_watch',
    label: 'Create watch',
    description:
      'Message yourself when something changes: files on your computer, a URL, the output of a command, or what one of your MCP tools answers. It is checked every interval_minutes; the first check only records where it starts, and later checks message you with what changed. Watches are skipped while you are stopped.',
    promptGuidelines: [
      'Prefer create_watch over a schedule that checks for changes itself: a watch only wakes you when something changed.',
      'Call list_triggers before create_watch, and change an existing watch rather than adding a duplicate.',
      'Use fields to ignore parts of a JSON result that change on every check, such as timestamps.',
    ],
    parameters: Type.Object({
      name: Type.String({ description: 'A short name, such as "New invoices"', maxLength: 100 }),
      message: Type.String({ description: 'What you will receive before the change: instructions for your future self' }),
      source: WatchFields.source,
      target: WatchFields.target,
      connector: Type.Optional(WatchFields.connector),
      arguments: Type.Optional(WatchFields.arguments),
      interval_minutes: Type.Optional(WatchFields.interval_minutes),
      fields: Type.Optional(WatchFields.fields),
      enabled: Type.Optional(Type.Boolean({ description: 'Defaults to true' })),
    }),
  })

  tool({
    name: 'update_watch',
    label: 'Update watch',
    description:
      'Change one of your watches. Leave out what stays the same. Changing what it watches starts over from a fresh first check.',
    parameters: Type.Object({
      id: Type.String({ description: 'The trigger id from list_triggers' }),
      name: Type.Optional(Type.String({ maxLength: 100 })),
      message: Type.Optional(Type.String()),
      source: Type.Optional(WatchFields.source),
      target: Type.Optional(WatchFields.target),
      connector: Type.Optional(WatchFields.connector),
      arguments: Type.Optional(WatchFields.arguments),
      interval_minutes: Type.Optional(WatchFields.interval_minutes),
      fields: Type.Optional(WatchFields.fields),
      enabled: Type.Optional(Type.Boolean()),
    }),
  })

  tool({
    name: 'delete_watch',
    label: 'Delete watch',
    description: 'Delete one of your watches.',
    parameters: Type.Object({ id: Type.String({ description: 'The trigger id from list_triggers' }) }),
  })

  tool({
    name: 'list_agents',
    label: 'List agents',
    description:
      "List the other agents of your space: their ids, names, descriptions, and whether they are running. Read the descriptions to find the agent that can help.",
    parameters: Type.Object({}),
  })

  tool({
    name: 'send_message',
    label: 'Send message',
    description:
      "Send a message to another agent of your space. It arrives in their chat like a message from the person, with a header naming you, and they work on it on their own. Their answer is not returned here: if they reply, it arrives later as a message to you. Stopped agents cannot receive messages.",
    promptGuidelines: [
      'Call list_agents before send_message to find the right agent by its description.',
      'Make a message to another agent self-contained: they cannot see your conversation.',
      'Do not answer a message from another agent just to acknowledge or thank it, so that agents do not message each other back and forth forever.',
    ],
    parameters: Type.Object({
      to: Type.String({ description: 'The agent id from list_agents, or its exact name' }),
      message: Type.String({ minLength: 1 }),
    }),
  })
}
