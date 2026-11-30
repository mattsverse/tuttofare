import {
  type Agent,
  clearSubagentsMutation,
  getAgentOptions,
  listSubagentsOptions,
  problemMessage,
  stopAgentMutation,
} from '@tuttofare/api'
import { useMutation, useQuery } from '@tanstack/react-query'
import {
  BotIcon,
  CheckIcon,
  ChevronDownIcon,
  ChevronRightIcon,
  CircleSlashIcon,
  MessageCircleIcon,
  MessageCircleQuestionIcon,
  SquareIcon,
  TriangleAlertIcon,
} from 'lucide-react'
import { useState } from 'react'
import { toast } from 'sonner'
import { AgentAvatar } from '@/components/AgentAvatar'
import { Markdown } from '@/components/Markdown'
import { Button } from '@/components/ui/button'
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from '@/components/ui/collapsible'
import { Spinner } from '@/components/ui/spinner'
import type { SubagentNote } from '@/lib/subagents'
import { cn } from '@/lib/utils'
import { SpaceLink } from '@/components/SpaceLink'

type Phase = 'working' | 'starting' | 'done' | 'failed' | 'stopped'

/** What a sub-agent is doing, from its task state and its process. */
function phaseOf(agent: Agent): Phase {
  const { status, subtask } = agent
  if (status.state === 'running' && status.busy) return 'working'
  if (subtask?.state === 'failed' || status.state === 'backoff') return 'failed'
  if (subtask?.state === 'working') return status.state === 'stopped' ? 'stopped' : 'starting'
  if (subtask?.state === 'cancelled') return 'stopped'
  return 'done'
}

const phaseLabels: Record<Phase, string> = {
  working: 'Working',
  starting: 'Starting',
  done: 'Done',
  failed: 'Failed',
  stopped: 'Stopped',
}

function PhaseBadge({ phase }: { phase: Phase }) {
  const icon = {
    working: <Spinner className="size-3.5" />,
    starting: <Spinner className="size-3.5" />,
    done: <CheckIcon className="size-3.5 text-emerald-600 dark:text-emerald-400" />,
    failed: <TriangleAlertIcon className="size-3.5 text-destructive" />,
    stopped: <CircleSlashIcon className="size-3.5" />,
  }[phase]
  return (
    <span className="inline-flex shrink-0 items-center gap-1 text-xs text-muted-foreground">
      {icon}
      {phaseLabels[phase]}
    </span>
  )
}

/**
 * The sub-agents of the agent on screen: what each works on and where it is, a way into its
 * conversation, and a stop button. Hidden while the agent has none.
 */
export function SubagentsTray({ agent }: { agent: Agent }) {
  const path = { path: { id: agent.id } }
  const children = useQuery(listSubagentsOptions(path))
  // Starts as one line: the conversation is what the page is for.
  const [open, setOpen] = useState(false)
  const stop = useMutation({ ...stopAgentMutation(), onError: (error) => toast.error(problemMessage(error)) })
  const clear = useMutation({
    ...clearSubagentsMutation(),
    onSuccess: ({ deleted }) => {
      void children.refetch()
      toast.success(deleted === 1 ? 'Cleared 1 sub-agent' : `Cleared ${deleted} sub-agents`)
    },
    onError: (error) => toast.error(problemMessage(error)),
  })

  const list = children.data ?? []
  if (list.length === 0) return null
  const phases = list.map(phaseOf)
  const activeAgents = list.filter((_, index) => phases[index] === 'working' || phases[index] === 'starting')
  const active = activeAgents.length
  // Sub-agents ask in their own conversation, such as before using a skill.
  const asking = list.filter((child) => child.status.pending_input.length > 0).length
  // What "Clear finished" deletes: the server keeps the ones still on their task.
  const finished = list.filter((child) => child.subtask?.state !== 'working' && !child.status.busy).length

  return (
    <Collapsible open={open} onOpenChange={setOpen} className="border-b bg-muted/20">
      <div className="mx-auto flex w-full max-w-3xl items-center gap-2 px-4 py-2">
        <CollapsibleTrigger className="group flex min-w-0 flex-1 cursor-pointer items-center gap-2 text-sm">
          <BotIcon className="size-4 shrink-0 text-muted-foreground" />
          <span className="font-medium">Sub-agents</span>
          {active > 0 && (
            <span className="flex shrink-0 -space-x-1.5" aria-hidden>
              {activeAgents.slice(0, 4).map((child) => (
                <AgentAvatar key={child.id} avatar={child.avatar} className="size-5 rounded-full ring-2 ring-background" />
              ))}
            </span>
          )}
          <span className="truncate text-muted-foreground">
            {active > 0 ? `${active} working` : 'none working'} · {list.length} in all
          </span>
          {asking > 0 && (
            <span className="inline-flex shrink-0 items-center gap-1 text-xs text-amber-600 dark:text-amber-400">
              <MessageCircleQuestionIcon className="size-3.5" />
              {asking === 1 ? '1 needs your input' : `${asking} need your input`}
            </span>
          )}
          <ChevronDownIcon className="size-4 shrink-0 text-muted-foreground transition-transform group-data-[panel-open]:rotate-180" />
        </CollapsibleTrigger>
        {finished > 0 && (
          <Button
            variant="ghost"
            size="sm"
            className="shrink-0 text-xs"
            disabled={clear.isPending}
            onClick={() => clear.mutate(path)}
            title="Delete the sub-agents that are not working, with their conversations"
          >
            Clear finished
          </Button>
        )}
      </div>
      <CollapsibleContent>
        <ul className="mx-auto grid max-h-60 w-full max-w-3xl gap-1 overflow-y-auto px-4 pb-3">
          {list.map((child, index) => {
            const phase = phases[index] ?? 'done'
            const running = child.desired_state === 'running'
            return (
              <li key={child.id} className="group/row flex items-center gap-2 rounded-lg border bg-background px-2 py-1.5">
                <AgentAvatar avatar={child.avatar} className="size-6 shrink-0" />
                <SpaceLink
                  to={`/agents/${child.id}`}
                  className="flex min-w-0 flex-1 items-baseline gap-2 rounded outline-none focus-visible:ring-2 focus-visible:ring-ring/50"
                >
                  <span className="truncate text-sm font-medium">{child.name}</span>
                  {child.subtask && child.subtask.task !== child.name && (
                    <span className="hidden truncate text-xs text-muted-foreground sm:inline">{child.subtask.task}</span>
                  )}
                </SpaceLink>
                {child.status.pending_input.length > 0 ? (
                  <SpaceLink
                    to={`/agents/${child.id}`}
                    className="inline-flex shrink-0 items-center gap-1 text-xs text-amber-600 dark:text-amber-400"
                  >
                    <MessageCircleQuestionIcon className="size-3.5" />
                    Needs your input
                  </SpaceLink>
                ) : (
                  <PhaseBadge phase={phase} />
                )}
                {running && (phase === 'working' || phase === 'starting') && (
                  <Button
                    variant="ghost"
                    size="icon-sm"
                    className="shrink-0"
                    aria-label={`Stop ${child.name}`}
                    title="Stop"
                    disabled={stop.isPending}
                    onClick={() => stop.mutate({ path: { id: child.id } })}
                  >
                    <SquareIcon />
                  </Button>
                )}
                <SpaceLink to={`/agents/${child.id}`} aria-hidden tabIndex={-1} className="shrink-0 text-muted-foreground">
                  <ChevronRightIcon className="size-4" />
                </SpaceLink>
              </li>
            )
          })}
        </ul>
      </CollapsibleContent>
    </Collapsible>
  )
}

/** The way back up from a sub-agent: its parent, then its task. */
export function ParentCrumb({ agent }: { agent: Agent }) {
  const parentId = agent.subtask?.parent_id ?? ''
  const parent = useQuery({ ...getAgentOptions({ path: { id: parentId } }), enabled: parentId !== '' })
  if (!agent.subtask) return null
  return (
    <nav aria-label="Parent agent" className="flex min-w-0 shrink items-center gap-1.5 text-sm">
      <SpaceLink
        to={`/agents/${parentId}`}
        className="flex min-w-0 items-center gap-1.5 rounded-md text-muted-foreground outline-none hover:text-foreground focus-visible:ring-2 focus-visible:ring-ring/50"
      >
        {parent.data && <AgentAvatar avatar={parent.data.avatar} className="size-5 shrink-0" />}
        {/* A header narrower than 48rem keeps the avatar only: the room goes to this agent's name and model. */}
        <span className={cn('truncate', parent.data && '@max-3xl/header:sr-only')}>{parent.data?.name ?? 'Parent'}</span>
      </SpaceLink>
      <ChevronRightIcon className="size-4 shrink-0 text-muted-foreground" aria-hidden />
    </nav>
  )
}

/** Where a sub-agent is with its task, for its own page. */
export function SubtaskBanner({ agent }: { agent: Agent }) {
  if (!agent.subtask) return null
  const phase = phaseOf(agent)
  return (
    <div className="border-b bg-muted/20">
      <div className="mx-auto flex w-full max-w-3xl items-center gap-2 px-4 py-2 text-sm">
        <span className="shrink-0 text-muted-foreground">Task</span>
        <span className="min-w-0 flex-1 truncate" title={agent.subtask.task}>
          {agent.subtask.task}
        </span>
        <PhaseBadge phase={phase} />
      </div>
    </div>
  )
}

/** A message between an agent and a sub-agent, shown in place of a message from the person. */
export function SubagentNoteCard({ note }: { note: SubagentNote }) {
  const failed = (note.kind === 'report' && note.outcome === 'failed') || note.kind === 'model-fallback'
  const [open, setOpen] = useState(true)
  const Icon = failed ? TriangleAlertIcon : note.kind === 'report' ? CheckIcon : MessageCircleIcon
  return (
    <Collapsible
      open={open}
      onOpenChange={setOpen}
      className={cn(
        'w-full rounded-xl border bg-muted/30 text-sm',
        failed && 'border-destructive/30 bg-destructive/5',
      )}
    >
      <div className="flex items-start gap-2 px-3 py-2">
        <Icon className={cn('mt-0.5 size-4 shrink-0 text-muted-foreground', failed && 'text-destructive')} />
        <p className="min-w-0 flex-1">
          <NoteTitle note={note} />
        </p>
        <CollapsibleTrigger
          className="group shrink-0 cursor-pointer rounded text-muted-foreground hover:text-foreground"
          aria-label={open ? 'Collapse' : 'Expand'}
        >
          <ChevronDownIcon className="size-4 transition-transform group-data-[panel-open]:rotate-180" />
        </CollapsibleTrigger>
      </div>
      <CollapsibleContent className="border-t px-3 py-2">
        <Markdown text={note.body} streaming={false} />
      </CollapsibleContent>
    </Collapsible>
  )
}

function NoteTitle({ note }: { note: SubagentNote }) {
  switch (note.kind) {
    case 'report':
      return (
        <>
          <SenderLink note={note} /> {note.outcome}
          <span className="text-muted-foreground">: {note.task}</span>
        </>
      )
    case 'model-fallback':
      return <span className="text-destructive">{note.warning}</span>
    case 'from-subagent':
      return (
        <>
          Message from sub-agent <SenderLink note={note} />
        </>
      )
    default:
      return (
        <>
          Message from <span className="font-medium text-foreground">{note.name}</span>, which started this agent
        </>
      )
  }
}

function SenderLink({ note }: { note: Extract<SubagentNote, { id: string }> }) {
  return (
    <SpaceLink to={`/agents/${note.id}`} className="font-medium text-foreground underline-offset-4 hover:underline">
      {note.name}
    </SpaceLink>
  )
}
