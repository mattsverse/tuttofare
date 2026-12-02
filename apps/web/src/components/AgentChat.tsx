import {
  type Agent,
  type AnswerInputRequest,
  type InputRequest,
  abortAgentMutation,
  answerInputMutation,
  listSubagentsOptions,
  problemMessage,
} from '@tuttofare/api'
import type { MessagePart, UIMessage } from '@tanstack/ai/client'
import { useChat } from '@tanstack/ai-react'
import { useMutation, useQuery } from '@tanstack/react-query'
import {
  ArrowUpIcon,
  BrainIcon,
  ChevronRightIcon,
  ClockIcon,
  EyeIcon,
  MessageCircleQuestionIcon,
  MonitorIcon,
  MousePointerClickIcon,
  ScrollTextIcon,
  SquareIcon,
  WebhookIcon,
  WrenchIcon,
} from 'lucide-react'
import { memo, useEffect, useMemo, useRef, useState } from 'react'
import { toast } from 'sonner'
import { AgentApprovals, useRevealedUrls } from '@/components/AgentApprovals'
import { AgentAvatar } from '@/components/AgentAvatar'
import { QuestionAnswer } from '@/components/AskAnswer'
import { Markdown } from '@/components/Markdown'
import { Bubble, BubbleContent } from '@/components/ui/bubble'
import { Button } from '@/components/ui/button'
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from '@/components/ui/collapsible'
import { Input } from '@/components/ui/input'
import { InputGroup, InputGroupAddon, InputGroupButton, InputGroupTextarea } from '@/components/ui/input-group'
import { Marker, MarkerContent, MarkerIcon } from '@/components/ui/marker'
import { Message, MessageContent } from '@/components/ui/message'
import {
  MessageScroller,
  MessageScrollerButton,
  MessageScrollerContent,
  MessageScrollerItem,
  MessageScrollerProvider,
  MessageScrollerViewport,
} from '@/components/ui/message-scroller'
import { Spinner } from '@/components/ui/spinner'
import { markSeen } from '@/lib/agent-activity'
import { parsedMarkdown, warmMarkdown } from '@/lib/markdown'
import { useCurrentUser } from '@/lib/session'
import { agentConnection } from '@/lib/agent-connection'
import { type InputPayload, inputRequestOf } from '@/lib/agui'
import { formatOutput, summarizeArgs } from '@/lib/chat'
import { parseSubagentNote, spawnedId } from '@/lib/subagents'
import { type ChatItem, type FiredTrigger, TRIGGER_KEY, type TriggerKind, groupRuns, readTriggerEvent } from '@/lib/trigger-runs'
import {
  Trace,
  TraceCollapsible,
  TraceCollapsibleContent,
  TraceCollapsibleTrigger,
  TraceDescription,
  TraceIcon,
  TraceLine,
  TraceTitle,
} from '@/components/ui/trace'
import { SkillDrafts } from '@/components/SkillDrafts'
import { SubagentNoteCard } from '@/components/Subagents'
import { cn } from '@/lib/utils'
import { SpaceLink } from '@/components/SpaceLink'

/** `onTakeOver` opens the computer's screen in control, for the agent's `request_takeover`. */
export function AgentChat({ agent, onTakeOver }: { agent: Agent; onTakeOver: () => void }) {
  const running = agent.status.state === 'running'
  // Someone else has the computer: only they can hand it back.
  const me = useCurrentUser()
  const control = agent.status.control
  const heldBy = control && control.user_id !== me?.id ? control.user_name : null
  const connection = useMemo(() => agentConnection(agent.id), [agent.id])
  // Triggers announced for messages still streaming, until a snapshot carries them as metadata.
  const [liveTriggers, setLiveTriggers] = useState<ReadonlyMap<string, FiredTrigger>>(() => new Map())
  const chat = useChat({
    connection,
    threadId: agent.id,
    live: true,
    onError: (error) => toast.error(problemMessage(error)),
    onCustomEvent: (name, value) => {
      const event = name === TRIGGER_KEY ? readTriggerEvent(value) : null
      if (event) setLiveTriggers((current) => new Map(current).set(event.messageId, event.fired))
    },
  })

  // Work finished while this conversation is on screen has been seen.
  const settledAt = agent.status.settled_at
  useEffect(() => {
    if (settledAt != null) markSeen(agent.id, settledAt)
  }, [agent.id, settledAt])

  // A question answered in another tab, or one pi gave up on, is dropped here too. Only ids the
  // status has shown count, so an interrupt that arrives before its status is left alone.
  const pendingIds = new Set(agent.status.pending_input.map((request) => request.id))
  const shown = useRef(new Set<string>())
  useEffect(() => {
    for (const id of pendingIds) shown.current.add(id)
    for (const interrupt of chat.interrupts) {
      if (interrupt.kind !== 'generic' || interrupt.status !== 'pending') continue
      if (shown.current.has(interrupt.interruptId) && !pendingIds.has(interrupt.interruptId)) interrupt.cancel()
    }
  })

  const questions = chat.interrupts.filter(
    (interrupt) => interrupt.kind === 'generic' && pendingIds.has(interrupt.interruptId),
  )
  const asks = useAsks(agent, questions)
  const working = running && agent.status.busy && questions.length === 0
  const items = useChatItems(chat.messages, liveTriggers)
  // A run shows its own progress, so it replaces the "Working…" line.
  const runWorking = working && items.at(-1)?.kind === 'run'
  const holding = useHoldUnparsedHistory(agent.id, chat.messages, agent.status.busy)
  const revealedUrls = useRevealedUrls()
  const empty = chat.messages.length === 0 && asks.length === 0 && agent.status.skill_drafts.length === 0 && !working

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      {/* The scroller mounts with the first message, not around this placeholder: it counts its
          children, and a placeholder swapped for the whole history reads as new messages arriving,
          which pins the view to the first user message instead of the end. It also waits for the
          history's Markdown: unparsed, each message lays out as raw text and then jumps to its
          rendered height after the view was scrolled to the end. */}
      {holding ? (
        <div className="min-h-0 flex-1" />
      ) : empty ? (
        <div className="m-auto grid max-w-md justify-items-center gap-2 p-4 text-center">
          <AgentAvatar avatar={agent.avatar} className="size-16" />
          <p className="font-medium">{agent.name}</p>
          {agent.description && <p className="text-sm text-muted-foreground">{agent.description}</p>}
          <p className="text-sm text-muted-foreground">
            {running ? 'No messages yet. Say hello.' : 'Start the agent to see and continue its conversation.'}
          </p>
          {/* Its requests wait however long it takes, stopped or not, without a conversation to show. */}
          <div className="mt-4 grid w-full gap-3 text-left">
            <AgentApprovals agent={agent} revealed={revealedUrls} />
          </div>
        </div>
      ) : (
        <MessageScrollerProvider defaultScrollPosition="end">
          <MessageScroller className="min-h-0 flex-1">
            <MessageScrollerViewport>
              <MessageScrollerContent className="mx-auto w-full max-w-3xl px-4 py-6">
                {items.map((item, index) => {
                  const last = index === items.length - 1
                  return (
                    <ChatRow
                      key={item.kind === 'run' ? item.trigger.id : item.message.id}
                      item={item}
                      active={last && (item.kind === 'run' ? working : agent.status.busy)}
                    />
                  )
                })}
                {asks.map((ask) => (
                  <MessageScrollerItem key={ask.key} messageId={ask.key}>
                    {'child' in ask ? (
                      <SubagentQuestion child={ask.child} request={ask.request} />
                    ) : (
                      <InputCard
                        request={ask.request}
                        asker={agent}
                        // Only an answer on its way: a refused one ('error') can be given again.
                        busy={
                          ask.interrupt.status === 'validating' ||
                          ask.interrupt.status === 'staged' ||
                          ask.interrupt.status === 'submitting'
                        }
                        onAnswer={(payload) => ask.interrupt.resolveInterrupt(payload)}
                        onDismiss={() => ask.interrupt.cancel()}
                        onTakeOver={onTakeOver}
                        heldBy={heldBy}
                      />
                    )}
                  </MessageScrollerItem>
                ))}
                <SkillDrafts agent={agent} onSend={(text) => void chat.sendMessage(text)} />
                <AgentApprovals agent={agent} revealed={revealedUrls} />
                {working && !runWorking && (
                  <MessageScrollerItem>
                    <Marker role="status">
                      <MarkerIcon>
                        <Spinner />
                      </MarkerIcon>
                      <MarkerContent>Working…</MarkerContent>
                    </Marker>
                  </MessageScrollerItem>
                )}
              </MessageScrollerContent>
            </MessageScrollerViewport>
            <MessageScrollerButton />
          </MessageScroller>
        </MessageScrollerProvider>
      )}
      <Composer
        agent={agent}
        onSend={(text) => chat.sendMessage(text)}
        sending={chat.status === 'submitted'}
      />
    </div>
  )
}

/**
 * The conversation's messages grouped into runs (`groupRuns`). Each call hands the last result back,
 * so a streamed chunk renews only the item it changed and the rows of the others skip rendering.
 */
function useChatItems(messages: readonly UIMessage[], live: ReadonlyMap<string, FiredTrigger>): readonly ChatItem[] {
  const [grouped, setGrouped] = useState(() => ({ messages, live, items: groupRuns(messages, live) }))
  if (grouped.messages === messages && grouped.live === live) return grouped.items
  // Kept from the previous render, as React has it: https://react.dev/reference/react/useState#storing-information-from-previous-renders
  const next = { messages, live, items: groupRuns(messages, live, grouped.items) }
  setGrouped(next)
  return next.items
}

/**
 * One item of the conversation. `active` while the agent is still at work on it: the last item, as
 * it streams. Memoized, so the rest of the history skips each streamed chunk.
 */
const ChatRow = memo(function ChatRow({ item, active }: { item: ChatItem; active: boolean }) {
  if (item.kind === 'run') {
    // A trigger isn't the person speaking, so it doesn't pull the view to itself.
    return (
      <MessageScrollerItem messageId={item.trigger.id}>
        <TriggerRun run={item} running={active} />
      </MessageScrollerItem>
    )
  }
  const { message } = item
  return (
    <MessageScrollerItem messageId={message.id} scrollAnchor={message.role === 'user'}>
      <ChatMessage message={message} streaming={active && message.role === 'assistant'} />
    </MessageScrollerItem>
  )
})

/**
 * Every question waiting in the agent's conversation, in the order asked: its own (`interrupts`)
 * and its sub-agents', which are answered on the sub-agent. The tray keeps the list of sub-agents,
 * and the status stream their questions, current.
 */
function useAsks(agent: Agent, interrupts: ReturnType<typeof useChat>['interrupts']) {
  const topLevel = agent.subtask == null
  const subagents = useQuery({ ...listSubagentsOptions({ path: { id: agent.id } }), enabled: topLevel })
  const own = interrupts.flatMap((interrupt) => {
    if (interrupt.kind !== 'generic') return []
    const request = inputRequestOf(interrupt)
    return request ? [{ at: request.asked_at, key: interrupt.id, interrupt, request }] : []
  })
  const children = (topLevel ? (subagents.data ?? []) : []).flatMap((child) =>
    child.status.pending_input
      .filter((request) => request.kind !== 'takeover')
      .map((request) => ({ at: request.asked_at, key: `${child.id}:${request.id}`, child, request })),
  )
  return [...own, ...children].toSorted((a, b) => a.at - b.at)
}

/**
 * Whether to hold back the thread's first history to arrive while its Markdown parses. It latches:
 * messages that arrive later render as they come.
 */
function useHoldUnparsedHistory(threadId: string, messages: readonly UIMessage[], busy: boolean): boolean {
  // Per thread: the chat stays mounted when another agent is opened.
  const [parsedFor, setParsedFor] = useState<string>()
  const parsed = parsedFor === threadId
  const pending = parsed || messages.length === 0 ? [] : markdownOf(messages, busy).filter((parse) => parse.status === 'pending')
  const latch = !parsed && messages.length > 0
  useEffect(() => {
    let live = latch
    if (live) {
      void Promise.allSettled(pending).then(() => {
        if (live) setParsedFor(threadId)
      })
    }
    return () => {
      live = false
    }
  })
  return pending.length > 0
}

/**
 * Starts parsing every Markdown text the history shows (cached, so the messages reuse it). While the
 * agent is busy, the reply it is writing renders in streaming mode, a separate parse.
 */
function markdownOf(messages: readonly UIMessage[], busy: boolean) {
  const texts = messages.flatMap((message) =>
    message.parts.flatMap((part) => {
      if (part.type !== 'text') return []
      if (message.role === 'assistant') return [part.content]
      const note = message.role === 'user' ? parseSubagentNote(part.content) : null
      return note ? [note.body] : []
    }),
  )
  const parses = warmMarkdown(texts)
  const writing = busy ? messages.at(-1) : undefined
  const part = writing?.role === 'assistant' ? writing.parts.at(-1) : undefined
  if (part?.type === 'text' || part?.type === 'thinking') parses.push(parsedMarkdown(part.content, { streaming: true }))
  return parses
}

function ChatMessage({ message, streaming }: { message: UIMessage; streaming: boolean }) {
  if (message.role === 'system') {
    const text = message.parts.map((part) => (part.type === 'text' ? part.content : '')).join('\n')
    return (
      <Marker variant="separator">
        <MarkerContent className="line-clamp-2 text-xs">{text}</MarkerContent>
      </Marker>
    )
  }
  const user = message.role === 'user'
  // Reports and messages between an agent and its sub-agents arrive as user messages.
  const note = user && message.parts.length === 1 && message.parts[0]?.type === 'text' ? parseSubagentNote(message.parts[0].content) : null
  if (note) {
    return (
      <Message align="start">
        <MessageContent className="w-full">
          <SubagentNoteCard note={note} />
        </MessageContent>
      </Message>
    )
  }
  const metadata = (message.metadata ?? {}) as { stopReason?: string; errorMessage?: string }
  return (
    <Message align={user ? 'end' : 'start'}>
      <MessageContent>
        {message.parts.map((part, index) => (
          // Parts have no ids; they are only ever appended, so the position is stable.
          // react-doctor-disable-next-line react-doctor/no-array-index-as-key
          <Part key={index} part={part} user={user} streaming={streaming && index === message.parts.length - 1} />
        ))}
        {metadata.stopReason === 'error' && (
          <Bubble variant="destructive">
            <BubbleContent>{metadata.errorMessage ?? 'The model returned an error.'}</BubbleContent>
          </Bubble>
        )}
        {metadata.stopReason === 'aborted' && (
          <Marker>
            <MarkerIcon>
              <SquareIcon />
            </MarkerIcon>
            <MarkerContent className="text-xs">Stopped</MarkerContent>
          </Marker>
        )}
      </MessageContent>
    </Message>
  )
}

const TRIGGER_ICONS = { schedule: ClockIcon, watch: EyeIcon, webhook: WebhookIcon } satisfies Record<TriggerKind, unknown>
const TRIGGER_LABELS = { schedule: 'Schedule', watch: 'Watch', webhook: 'Webhook' } satisfies Record<TriggerKind, string>

/** A trigger and everything the agent did about it. Runs with nothing to say start folded. */
function TriggerRun({ run, running }: { run: Extract<ChatItem, { kind: 'run' }>; running: boolean }) {
  // Follows the run (open while working or when it has something to say) until the person picks.
  const [open, setOpen] = useState<boolean>()
  const { fired, messages } = run
  const Icon = TRIGGER_ICONS[fired.kind]
  const label = TRIGGER_LABELS[fired.kind]
  const tools = messages.reduce((count, message) => count + message.parts.filter((part) => part.type === 'tool-call').length, 0)
  const details = [
    fired.at && formatFiredAt(fired.at),
    tools > 0 && `${tools} tool ${tools === 1 ? 'call' : 'calls'}`,
    !running && run.quiet && 'nothing to report',
  ].filter(Boolean)
  return (
    <Trace>
      <TraceCollapsible open={open ?? (running || !run.quiet)} onOpenChange={setOpen}>
        <TraceCollapsibleTrigger>
          <TraceLine status={running ? 'running' : undefined}>
            <TraceIcon>
              <Icon />
            </TraceIcon>
            <TraceTitle>
              {running ? 'Running' : 'Ran'} {label.toLowerCase()} <span className="font-medium text-foreground">{fired.name}</span>
            </TraceTitle>
            {details.length > 0 && <TraceDescription>{details.join(' · ')}</TraceDescription>}
          </TraceLine>
        </TraceCollapsibleTrigger>
        <TraceCollapsibleContent className="flex flex-col gap-4 text-foreground">
          <Trace>
            <TraceCollapsible>
              <TraceCollapsibleTrigger>
                <TraceLine>
                  <TraceIcon>
                    <ScrollTextIcon />
                  </TraceIcon>
                  <TraceTitle>{label} prompt</TraceTitle>
                </TraceLine>
              </TraceCollapsibleTrigger>
              <TraceCollapsibleContent className="max-h-80 overflow-auto font-mono text-xs whitespace-pre-wrap">
                {run.prompt}
              </TraceCollapsibleContent>
            </TraceCollapsible>
          </Trace>
          {messages.map((message, index) => (
            <ChatMessage
              key={message.id}
              message={message}
              streaming={running && index === messages.length - 1 && message.role === 'assistant'}
            />
          ))}
        </TraceCollapsibleContent>
      </TraceCollapsible>
    </Trace>
  )
}

/** The time alone for today, with the date otherwise. */
function formatFiredAt(at: Date): string {
  const today = at.toDateString() === new Date().toDateString()
  return at.toLocaleString(undefined, today ? { timeStyle: 'short' } : { dateStyle: 'medium', timeStyle: 'short' })
}

function Part({ part, user, streaming }: { part: MessagePart; user: boolean; streaming: boolean }) {
  switch (part.type) {
    case 'text':
      return <TextPart content={part.content} user={user} streaming={streaming} />
    case 'thinking':
      if (!part.content.trim()) return null
      return (
        <Disclosure icon={<BrainIcon />} label="Thinking">
          <Markdown text={part.content} streaming={streaming} />
        </Disclosure>
      )
    case 'tool-call':
      return <ToolCallPart part={part} />
    case 'tool-result':
      // Shown inside its tool call; only failures get their own line.
      if (part.state !== 'error') return null
      return (
        <Bubble variant="destructive">
          <BubbleContent className="font-mono text-xs whitespace-pre-wrap">
            {formatOutput(part.content) || 'The tool failed.'}
          </BubbleContent>
        </Bubble>
      )
    default:
      return null
  }
}

function TextPart({ content, user, streaming }: { content: string; user: boolean; streaming: boolean }) {
  if (!content.trim()) return null
  if (user) {
    return (
      <Bubble variant="muted" align="end">
        <BubbleContent className="whitespace-pre-wrap">{content}</BubbleContent>
      </Bubble>
    )
  }
  return (
    <Bubble variant="ghost" align="start">
      <BubbleContent>
        <Markdown text={content} streaming={streaming} />
      </BubbleContent>
    </Bubble>
  )
}

function ToolCallPart({ part }: { part: Extract<MessagePart, { type: 'tool-call' }> }) {
  const done = part.state === 'complete' || part.output !== undefined
  const spawned = part.name === 'spawn_subagent' ? spawnedId(part.output) : null
  const disclosure = (
    <Disclosure
      icon={done ? <WrenchIcon /> : <Spinner />}
      label={
        <>
          <span className="font-medium text-foreground">{part.name}</span>{' '}
          <span className="font-mono">{summarizeArgs(part.input ?? safeParse(part.arguments))}</span>
        </>
      }
    >
      <pre className="max-h-80 overflow-auto whitespace-pre-wrap">
        {part.output === undefined ? 'Running…' : formatOutput(part.output) || '(no output)'}
      </pre>
    </Disclosure>
  )
  if (!spawned) return disclosure
  return (
    <>
      {disclosure}
      <Marker className="text-xs">
        <MarkerIcon>
          <ChevronRightIcon />
        </MarkerIcon>
        <MarkerContent>
          <SpaceLink to={`/agents/${spawned}`}>Open the sub-agent's conversation</SpaceLink>
        </MarkerContent>
      </Marker>
    </>
  )
}

function safeParse(json: string): unknown {
  try {
    return JSON.parse(json)
  } catch {
    return json
  }
}

function Disclosure({ icon, label, children }: { icon: React.ReactNode; label: React.ReactNode; children: React.ReactNode }) {
  return (
    <Collapsible className="w-full min-w-0">
      <CollapsibleTrigger className="group/disclosure w-full min-w-0 cursor-pointer">
        <Marker className="text-xs">
          <MarkerIcon>{icon}</MarkerIcon>
          <MarkerContent className="truncate">{label}</MarkerContent>
          <ChevronRightIcon className="ml-auto size-3.5! shrink-0 transition-transform group-data-[panel-open]/disclosure:rotate-90" />
        </Marker>
      </CollapsibleTrigger>
      <CollapsibleContent className="mt-2 rounded-lg border bg-muted/30 p-3 text-xs text-muted-foreground">
        {children}
      </CollapsibleContent>
    </Collapsible>
  )
}

/** A question of a sub-agent, answered on the sub-agent: the answer goes straight to it. */
function SubagentQuestion({ child, request }: { child: Agent; request: InputRequest }) {
  const answer = useMutation({ ...answerInputMutation(), onError: (error) => toast.error(problemMessage(error)) })
  const send = (body: AnswerInputRequest) => {
    if (!answer.isPending) answer.mutate({ path: { id: child.id, request_id: request.id }, body })
  }
  return <QuestionCard request={request} asker={child} busy={answer.isPending} onAnswer={send} onDismiss={() => send({})} />
}

/** Who asks a question: the agent of the conversation, or one of its sub-agents. */
type Asker = Pick<Agent, 'name' | 'avatar'>

/** A question the agent is waiting on: a request to take over its computer, or any other. */
function InputCard({
  request,
  asker,
  onTakeOver,
  heldBy,
  ...props
}: {
  request: InputRequest | undefined
  asker: Asker
  busy: boolean
  onAnswer: (payload: InputPayload) => void
  onDismiss: () => void
  onTakeOver: () => void
  heldBy: string | null
}) {
  if (request?.kind === 'takeover') {
    return <TakeoverCard request={request} heldBy={heldBy} onTakeOver={onTakeOver} {...props} />
  }
  return <QuestionCard request={request} asker={asker} {...props} />
}

function QuestionCard({
  request,
  asker,
  busy,
  onAnswer,
  onDismiss,
}: {
  request: InputRequest | undefined
  asker: Asker
  busy: boolean
  onAnswer: (payload: InputPayload) => void
  onDismiss: () => void
}) {
  if (!request) return null
  return (
    <div className="grid gap-3 rounded-xl border border-amber-500/40 bg-amber-500/5 p-4 text-sm">
      <p className="flex items-center gap-2 text-xs text-muted-foreground">
        <AgentAvatar avatar={asker.avatar} className="size-5 shrink-0" />
        <span className="truncate">{asker.name} asks</span>
      </p>
      <p className="flex items-start gap-2 font-medium">
        <MessageCircleQuestionIcon className="mt-0.5 size-4 shrink-0 text-amber-500" />
        <span className="whitespace-pre-wrap">{request.title || 'The agent needs your input.'}</span>
      </p>
      {request.message && <p className="whitespace-pre-wrap text-muted-foreground">{request.message}</p>}
      <QuestionAnswer request={request} busy={busy} onAnswer={onAnswer} />
      <div className="flex items-center gap-3 text-xs text-muted-foreground">
        <button type="button" className="underline underline-offset-4 hover:text-foreground" disabled={busy} onClick={onDismiss}>
          Dismiss
        </button>
        {request.expires_at && <span>Answers itself at {new Date(request.expires_at).toLocaleTimeString()}</span>}
      </div>
    </div>
  )
}

/** The agent asks a person to take over its computer's screen (`request_takeover`). */
function TakeoverCard({
  request,
  busy,
  heldBy,
  onAnswer,
  onDismiss,
  onTakeOver,
}: {
  request: InputRequest
  busy: boolean
  /** Who else has control of the computer, if anyone: only they can be done with it. */
  heldBy: string | null
  onAnswer: (payload: InputPayload) => void
  onDismiss: () => void
  onTakeOver: () => void
}) {
  const [note, setNote] = useState('')
  return (
    <div className="grid gap-3 rounded-xl border border-amber-500/40 bg-amber-500/5 p-4 text-sm">
      <p className="flex items-start gap-2 font-medium">
        <MonitorIcon className="mt-0.5 size-4 shrink-0 text-amber-500" />
        <span>The agent needs you to take over its computer.</span>
      </p>
      <p className="whitespace-pre-wrap">{request.title}</p>
      <form
        className="grid gap-2"
        onSubmit={(event) => {
          event.preventDefault()
          onAnswer({ value: note })
        }}
      >
        <Input
          value={note}
          placeholder="Note for the agent when you are done (optional)"
          aria-label="Note for the agent"
          onChange={(event) => setNote(event.target.value)}
        />
        <div className="flex flex-wrap gap-2">
          <Button type="button" size="sm" disabled={heldBy != null} onClick={onTakeOver}>
            <MousePointerClickIcon /> Take control
          </Button>
          <Button type="submit" size="sm" variant="outline" disabled={busy || heldBy != null}>
            Done
          </Button>
        </div>
        {heldBy && <p className="text-xs text-muted-foreground">{heldBy} has control of the computer now.</p>}
      </form>
      <div className="flex items-center gap-3 text-xs text-muted-foreground">
        <button type="button" className="underline underline-offset-4 hover:text-foreground" disabled={busy} onClick={onDismiss}>
          Decline
        </button>
        {request.expires_at && <span>The agent stops waiting at {new Date(request.expires_at).toLocaleTimeString()}</span>}
      </div>
    </div>
  )
}

function Composer({
  agent,
  onSend,
  sending,
}: {
  agent: Agent
  onSend: (text: string) => Promise<void>
  sending: boolean
}) {
  const [message, setMessage] = useState('')
  const running = agent.status.state === 'running'
  const busy = agent.status.busy
  const abort = useMutation({ ...abortAgentMutation(), onError: (error) => toast.error(problemMessage(error)) })
  const submit = () => {
    const text = message.trim()
    if (!text || !running) return
    setMessage('')
    if (busy) toast('Queued until the agent finishes its current work')
    void onSend(text)
  }

  return (
    <form
      className="mx-auto w-full max-w-3xl px-4 pb-4"
      onSubmit={(event) => {
        event.preventDefault()
        submit()
      }}
    >
      <InputGroup>
        <InputGroupTextarea
          value={message}
          onChange={(event) => setMessage(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === 'Enter' && !event.shiftKey && !event.nativeEvent.isComposing) {
              event.preventDefault()
              submit()
            }
          }}
          placeholder={running ? `Message ${agent.name}…` : 'The agent is not running.'}
          disabled={!running}
          rows={2}
          className="max-h-60 min-h-16"
        />
        <InputGroupAddon align="block-end" className="gap-2">
          <span className="text-xs text-muted-foreground">Enter to send, Shift+Enter for a new line</span>
          {busy && (
            <InputGroupButton
              variant="outline"
              size="sm"
              className="ml-auto"
              disabled={abort.isPending}
              onClick={() => abort.mutate({ path: { id: agent.id } })}
            >
              <SquareIcon />
              Stop
            </InputGroupButton>
          )}
          <InputGroupButton
            type="submit"
            variant="default"
            size="icon-sm"
            className={cn(!busy && 'ml-auto')}
            disabled={!running || !message.trim() || sending}
            aria-label={busy ? 'Queue message' : 'Send message'}
          >
            <ArrowUpIcon />
          </InputGroupButton>
        </InputGroupAddon>
      </InputGroup>
    </form>
  )
}
