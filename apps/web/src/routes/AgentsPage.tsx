import {
  type Agent,
  type AnswerInputRequest,
  type InputRequest,
  answerInputMutation,
  createAgentMutation,
  listAgentsOptions,
  listAgentsQueryKey,
  listMessages,
  listMessagesQueryKey,
  listSubagentsOptions,
  problemMessage,
  stopAgentMutation,
} from '@tuttofare/api'
import { useMutation, useQueries, useQuery } from '@tanstack/react-query'
import { CheckIcon, CircleAlertIcon, MessageCircleQuestionIcon, MonitorIcon, PlusIcon, SparklesIcon, SquareIcon } from 'lucide-react'
import { useEffect, useState } from 'react'
import { useNavigate, useSearchParams } from 'react-router'
import { toast } from 'sonner'
import { AgentAvatar } from '@/components/AgentAvatar'
import { AgentFields } from '@/components/AgentFields'
import { QuestionAnswer } from '@/components/AskAnswer'
import { Markdown } from '@/components/Markdown'
import { SpaceLink } from '@/components/SpaceLink'
import { Button } from '@/components/ui/button'
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from '@/components/ui/card'
import { Spinner } from '@/components/ui/spinner'
import { agentActivity, markSeen, useSeen } from '@/lib/agent-activity'
import { readAgentFields } from '@/lib/agent-fields'
import { type AttentionItem, attentionItems, latestReply } from '@/lib/attention'
import { queryClient } from '@/lib/query'
import { oneClickOptions, pickPayload } from '@/lib/questions'
import { useSpaceLink, useSpacePath } from '@/lib/space'
import { cn } from '@/lib/utils'

/**
 * The space's home: what its agents need from you, one thing at a time. Questions first, then
 * failures, then results you haven't read; the sidebar lists every agent.
 */
export function AgentsPage() {
  // Statuses arrive on the stream AppLayout keeps open.
  const agents = useQuery(listAgentsOptions(useSpacePath()))
  const seen = useSeen()
  // `?new` opens the form, so the sidebar's "New agent" can link here.
  const [params, setParams] = useSearchParams()
  const creating = params.has('new')
  const setCreating = (value: boolean) => setParams(value ? { new: '' } : {}, { replace: true })
  // Each agent's sub-agents, for their questions: the sidebar runs the same queries.
  const subagents = useQueries({
    queries: (agents.data ?? []).map((agent) => listSubagentsOptions({ path: { id: agent.id } })),
    combine: (results) => results.flatMap((result) => result.data ?? []),
  })
  const { queue, item, skip, handle } = useQueue(agents.data ?? [], seen, subagents)
  const none = agents.data?.length === 0

  return (
    <div className="mx-auto grid max-w-2xl gap-6">
      <div className="flex items-center justify-between gap-4">
        <h1 className="text-2xl font-semibold">{none ? 'Agents' : queue.length === 0 ? 'All caught up' : `${queue.length} to go`}</h1>
        <div className="flex items-center gap-4">
          <Progress items={queue} current={item?.key} />
          {!creating && (
            <Button variant="outline" onClick={() => setCreating(true)}>
              <PlusIcon /> New agent
            </Button>
          )}
        </div>
      </div>
      {creating && <NewAgentCard onCancel={() => setCreating(false)} />}
      {agents.isError && <p className="text-sm text-destructive">{problemMessage(agents.error)}</p>}
      {none && !creating && <NoAgents />}
      {item && <FocusCard key={item.key} item={item} onSkip={skip} onHandled={() => handle(item.key)} />}
      {!item && agents.data && !none && <CaughtUp />}
      <Meanwhile agents={agents.data ?? []} seen={seen} />
    </div>
  )
}

/**
 * The attention queue, minus what was answered here: those hide until the status stream drops them,
 * so a slow round trip can't answer twice. Skipped items go to the back, in the order skipped.
 */
function useQueue(agents: Agent[], seen: Record<string, number>, subagents: Agent[]) {
  const [skipped, setSkipped] = useState<string[]>([])
  const [handled, setHandled] = useState<ReadonlySet<string>>(() => new Set())
  const queue = attentionItems(agents, seen, subagents)
    .filter((item) => !handled.has(item.key))
    .toSorted((a, b) => skipped.indexOf(a.key) - skipped.indexOf(b.key))
  const item = queue.at(0)
  const skip = item && queue.length > 1 ? () => setSkipped((s) => [...s.filter((k) => k !== item.key), item.key]) : undefined
  const handle = (key: string) => setHandled((current) => new Set(current).add(key))
  return { queue, item, skip, handle }
}

function NoAgents() {
  return (
    <Card>
      <CardHeader>
        <CardTitle>No agents yet</CardTitle>
        <CardDescription>
          An agent is a pi process that keeps running, with its own files and conversation. Create one to start.
        </CardDescription>
      </CardHeader>
    </Card>
  )
}

function CaughtUp() {
  return (
    <div className="grid justify-items-center gap-2 rounded-2xl border border-dashed px-6 py-14 text-center">
      <SparklesIcon className="size-6 text-muted-foreground" aria-hidden />
      <p className="font-medium">Nothing needs you</p>
      <p className="text-sm text-muted-foreground">Questions and results from your agents show up here.</p>
    </div>
  )
}

/** The agents at work right now, which need nothing yet. */
function Meanwhile({ agents, seen }: { agents: Agent[]; seen: Record<string, number> }) {
  const working = agents.filter((agent) => agentActivity(agent.status, seen[agent.id]) === 'working')
  if (working.length === 0) return null
  return (
    <div className="flex flex-wrap items-center gap-x-4 gap-y-2 text-sm text-muted-foreground">
      <span className="text-xs">Meanwhile</span>
      {working.map((agent) => (
        <SpaceLink key={agent.id} to={`/agents/${agent.id}`} className="inline-flex items-center gap-1.5 hover:text-foreground">
          <AgentAvatar avatar={agent.avatar} className="size-5" />
          {agent.name}
          <Spinner className="size-3" aria-label="Working" />
        </SpaceLink>
      ))}
    </div>
  )
}

function Progress({ items, current }: { items: AttentionItem[]; current: string | undefined }) {
  if (items.length < 2) return null
  return (
    <div className="flex items-center gap-1" aria-hidden>
      {items.map((i) => (
        <span
          key={i.key}
          className={cn(
            'h-1.5 rounded-full transition-[width,background-color] duration-200 ease-out',
            i.key === current ? 'w-5 bg-foreground' : 'w-1.5 bg-muted-foreground/30',
          )}
        />
      ))}
    </div>
  )
}

interface CardActions {
  /** Sends an answer to the question; an empty one dismisses it. */
  send: (payload: AnswerInputRequest) => void
  answering: boolean
  read: () => void
  open: () => void
  onSkip: (() => void) | undefined
}

function FocusCard({ item, onSkip, onHandled }: { item: AttentionItem; onSkip: (() => void) | undefined; onHandled: () => void }) {
  const { agent } = item
  const navigate = useNavigate()
  const link = useSpaceLink()
  const question = item.kind === 'question' ? agent.status.pending_input[0] : undefined
  const answer = useMutation({
    ...answerInputMutation(),
    onSuccess: onHandled,
    onError: (error) => toast.error(problemMessage(error)),
  })
  const actions: CardActions = {
    send: (payload) => {
      if (question && !answer.isPending) answer.mutate({ path: { id: agent.id, request_id: question.id }, body: payload })
    },
    answering: answer.isPending,
    read: () => {
      if (agent.status.settled_at != null) markSeen(agent.id, agent.status.settled_at)
    },
    open: () => void navigate(link(`/agents/${agent.id}`)),
    onSkip,
  }
  useCardKeys(item, actions)

  return (
    <article className="overflow-hidden rounded-2xl border bg-card shadow-sm animate-in fade-in slide-in-from-right-3 duration-200 ease-out motion-reduce:animate-none">
      <header className="flex items-center gap-3 border-b px-5 py-3">
        <AgentAvatar avatar={agent.avatar} className="size-8" />
        <div className="min-w-0 flex-1">
          <SpaceLink to={`/agents/${agent.id}`} className="block truncate font-medium hover:underline">
            {agent.name}
          </SpaceLink>
          <StatusLine item={item} />
        </div>
      </header>
      {/* Hidden when there is nothing to show, such as before a stopped agent's conversation loads. */}
      <div className="grid gap-4 px-5 py-5 empty:hidden">
        {item.kind !== 'failed' && <LatestReply agent={agent} muted={item.kind === 'question'} />}
        {question && <Question question={question} actions={actions} />}
        {item.kind === 'failed' && (
          <pre className="max-h-40 overflow-auto rounded-lg bg-destructive/10 p-3 font-mono text-xs whitespace-pre-wrap text-destructive">
            {agent.status.last_error ?? 'The agent stopped unexpectedly.'}
          </pre>
        )}
      </div>
      <footer className="flex flex-wrap items-center gap-2 border-t bg-muted/30 px-5 py-3">
        {question && <QuestionButtons agent={agent} question={question} actions={actions} />}
        {item.kind === 'failed' && <FailedButtons agent={agent} open={actions.open} />}
        {item.kind === 'done' && (
          <Button onClick={actions.read}>
            <CheckIcon /> Got it <Kbd>↵</Kbd>
          </Button>
        )}
        <span className="ml-auto flex gap-1">
          {question && question.kind !== 'takeover' && (
            <Button variant="ghost" disabled={actions.answering} onClick={() => actions.send({})}>
              Dismiss
            </Button>
          )}
          {item.kind !== 'failed' && (
            <Button variant="ghost" onClick={actions.open}>
              Open chat
            </Button>
          )}
          {onSkip && (
            <Button variant="ghost" onClick={onSkip}>
              Skip <Kbd>S</Kbd>
            </Button>
          )}
        </span>
      </footer>
    </article>
  )
}

/** Y/N or A, B, C… answer a one-click question; Enter reads a result or opens a failing agent; S skips. */
function useCardKeys(item: AttentionItem, actions: CardActions) {
  useEffect(() => {
    const question = item.kind === 'question' ? item.agent.status.pending_input[0] : undefined
    const options = question && oneClickOptions(question)
    const onKey = (event: KeyboardEvent) => {
      if (event.metaKey || event.ctrlKey || event.altKey || event.defaultPrevented) return
      if (event.target instanceof HTMLElement && event.target.closest('input, textarea, select, button, a, [contenteditable]')) return
      const index = question && options ? shortcutIndex(question, event.key.toLowerCase(), options.length) : -1
      if (question && index >= 0) actions.send(pickPayload(question, index))
      else if (event.key.toLowerCase() === 's' && actions.onSkip) actions.onSkip()
      else if (event.key === 'Enter' && item.kind === 'done') actions.read()
      else if (event.key === 'Enter' && item.kind === 'failed') actions.open()
      else return
      event.preventDefault()
    }
    document.addEventListener('keydown', onKey)
    return () => document.removeEventListener('keydown', onKey)
  })
}

const letters = 'abcdefgh'

/** The option a key picks: Y and N for a confirm, A, B, C… for a select. -1 for none. */
function shortcutIndex(question: InputRequest, key: string, count: number): number {
  const index = question.kind === 'confirm' ? ['y', 'n'].indexOf(key) : letters.indexOf(key)
  return index < count ? index : -1
}

function shortcutLabel(question: InputRequest, index: number): string {
  return question.kind === 'confirm' ? (index === 0 ? 'Y' : 'N') : letters.charAt(index).toUpperCase()
}

function StatusLine({ item }: { item: AttentionItem }) {
  const { status } = item.agent
  const label = {
    question: 'Asks you',
    failed: `Failed${status.restarts > 0 ? ` ${status.restarts} times` : ''}, retrying`,
    done: 'Finished',
  }[item.kind]
  return (
    <p className="flex items-center gap-1.5 text-xs text-muted-foreground">
      {item.kind === 'question' && <MessageCircleQuestionIcon className="size-3.5 text-amber-500" aria-hidden />}
      {item.kind === 'failed' && <CircleAlertIcon className="size-3.5 text-destructive" aria-hidden />}
      {item.kind === 'done' && <span className="size-2 rounded-full bg-emerald-500" aria-hidden />}
      {label}
      {status.settled_at != null && item.kind !== 'failed' && ` · ${ago(status.settled_at)}`}
    </p>
  )
}

/** The question, and the controls a question needs beyond one click. */
function Question({ question, actions }: { question: InputRequest; actions: CardActions }) {
  return (
    <div className="grid gap-3">
      <div>
        <p className="text-lg font-semibold text-balance whitespace-pre-wrap">{question.title || 'The agent needs your input.'}</p>
        {question.message && <p className="mt-1 text-sm whitespace-pre-wrap text-muted-foreground">{question.message}</p>}
      </div>
      {question.kind === 'takeover' && <p className="text-sm text-muted-foreground">It needs you to take over its computer.</p>}
      {question.kind !== 'takeover' && !oneClickOptions(question) && (
        <QuestionAnswer request={question} busy={actions.answering} onAnswer={actions.send} />
      )}
    </div>
  )
}

function QuestionButtons({ agent, question, actions }: { agent: Agent; question: InputRequest; actions: CardActions }) {
  if (question.kind === 'takeover') {
    return (
      <Button render={<SpaceLink to={`/agents/${agent.id}?screen=control`} />} nativeButton={false}>
        <MonitorIcon /> Take over
      </Button>
    )
  }
  return oneClickOptions(question)?.map((label, index) => (
    <Button
      key={label}
      variant={index === 0 ? 'default' : 'outline'}
      disabled={actions.answering}
      onClick={() => actions.send(pickPayload(question, index))}
    >
      <Kbd>{shortcutLabel(question, index)}</Kbd>
      {label}
    </Button>
  ))
}

/** A failing agent retries by itself; a person can look at it, or stop it retrying. */
function FailedButtons({ agent, open }: { agent: Agent; open: () => void }) {
  const stop = useMutation({
    ...stopAgentMutation(),
    onSuccess: () => void queryClient.invalidateQueries({ queryKey: listAgentsQueryKey({ path: { space_id: agent.space_id } }) }),
    onError: (error) => toast.error(problemMessage(error)),
  })
  return (
    <>
      <Button onClick={open}>
        Open agent <Kbd>↵</Kbd>
      </Button>
      <Button variant="outline" disabled={stop.isPending} onClick={() => stop.mutate({ path: { id: agent.id } })}>
        <SquareIcon /> Stop retrying
      </Button>
    </>
  )
}

/** The agent's last reply, as context for its question or as the result to read. */
function LatestReply({ agent, muted }: { agent: Agent; muted: boolean }) {
  // The conversation lives in the agent's process, so a stopped agent has none to show.
  const reply = useQuery({
    // Each finished turn reads its own reply, not one cached from before it (such as while asking).
    queryKey: [...listMessagesQueryKey({ path: { id: agent.id } }), agent.status.settled_at],
    queryFn: ({ signal }) => listMessages({ path: { id: agent.id }, signal, throwOnError: true }).then((response) => response.data),
    enabled: agent.status.state === 'running',
    select: (data) => latestReply(data.messages),
  })
  if (!reply.data) return null
  if (reply.data.failed) {
    return (
      <pre className="max-h-40 overflow-auto rounded-lg bg-destructive/10 p-3 font-mono text-xs whitespace-pre-wrap text-destructive">
        {reply.data.text}
      </pre>
    )
  }
  return (
    <div className={cn('max-h-64 overflow-y-auto text-sm', muted && 'text-muted-foreground')}>
      <Markdown text={reply.data.text} />
    </div>
  )
}

function Kbd({ children }: { children: string }) {
  return <kbd className="rounded border border-current/20 px-1 font-mono text-[0.65rem] leading-4 opacity-60">{children}</kbd>
}

function ago(at: number): string {
  const minutes = Math.round((Date.now() - at) / 60_000)
  if (minutes < 1) return 'just now'
  if (minutes < 60) return `${minutes} min ago`
  const hours = Math.round(minutes / 60)
  return hours < 24 ? `${hours} h ago` : `${Math.round(hours / 24)} d ago`
}

function NewAgentCard({ onCancel }: { onCancel: () => void }) {
  const navigate = useNavigate()
  const path = useSpacePath()
  const link = useSpaceLink()
  const create = useMutation({
    ...createAgentMutation(),
    onSuccess: (agent) => {
      void queryClient.invalidateQueries({ queryKey: listAgentsQueryKey(path) })
      void navigate(link(`/agents/${agent.id}`))
    },
  })

  return (
    <Card>
      <CardHeader>
        <CardTitle>New agent</CardTitle>
      </CardHeader>
      <CardContent>
        <form
          className="grid gap-4"
          onSubmit={(event) => {
            event.preventDefault()
            create.mutate({ ...path, body: { ...readAgentFields(event.currentTarget), start: true } })
          }}
        >
          <AgentFields />
          {create.isError && (
            <p role="alert" className="text-sm text-destructive">
              {problemMessage(create.error)}
            </p>
          )}
          <div className="flex gap-2">
            <Button type="submit" disabled={create.isPending}>
              {create.isPending ? 'Creating…' : 'Create and start'}
            </Button>
            <Button type="button" variant="ghost" onClick={onCancel}>
              Cancel
            </Button>
          </div>
        </form>
      </CardContent>
    </Card>
  )
}
