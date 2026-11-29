import type { ReactNode } from 'react'
import {
  ArrowUpIcon,
  ChevronRightIcon,
  ChevronsUpDownIcon,
  ClockIcon,
  GitBranchIcon,
  MessageCircleQuestionIcon,
  MonitorIcon,
  PanelLeftIcon,
  PlusIcon,
  TerminalIcon,
} from 'lucide-react'
import { AgentAvatar, type AgentKey, BrowserFrame, Kbd, type Status, StatusBadge } from './parts'

const sidebarAgents: { key: AgentKey; name: string; status: Status; note?: 'unread' | 'question' }[] = [
  { key: 'release', name: 'Release captain', status: 'working' },
  { key: 'inbox', name: 'Inbox triage', status: 'running', note: 'unread' },
  { key: 'support', name: 'Support desk', status: 'running', note: 'question' },
  { key: 'research', name: 'Market research', status: 'running' },
  { key: 'digest', name: 'Nightly digest', status: 'stopped' },
]

/** The main screen: the space's agents on the left, one agent's conversation on the right. */
export function AppMockup() {
  return (
    <BrowserFrame
      url="agents.acme.dev/s/acme/agents/release-captain"
      label="The Tuttofare app: a sidebar of agents and a conversation with the Release captain agent, which ran a scheduled check, used its computer, started a sub-agent and is asking a question."
    >
      <div className="flex h-[34rem]">
        <Sidebar />
        <div className="flex min-w-0 flex-1 flex-col">
          <ChatHeader />
          <div className="min-h-0 flex-1 overflow-hidden">
            <div className="mx-auto flex max-w-2xl flex-col gap-4 px-5 py-5">
              <TriggerMarker />
              <AssistantText>
                Morning. Overnight 3 PRs merged and <Kbd>main</Kbd> is green, except <Kbd>e2e/checkout</Kbd>, which
                failed twice on the same step. Rerunning it on my computer to see whether it is flaky.
              </AssistantText>
              <ToolTrace icon={<TerminalIcon className="size-3.5" />}>
                Ran <span className="font-medium text-foreground">computer_run</span>{' '}
                <span className="font-mono">pnpm test e2e/checkout --repeat 5</span>
              </ToolTrace>
              <ToolTrace icon={<GitBranchIcon className="size-3.5" />}>
                Started sub-agent <span className="font-medium text-foreground">Flaky tests</span>: bisect the last 12
                commits
              </ToolTrace>
              <AssistantText>
                It fails 2 of 5 runs, always on the payment iframe timeout. Flaky tests is bisecting; I'll post the
                culprit here.
              </AssistantText>
              <Question />
            </div>
          </div>
          <Composer />
        </div>
      </div>
    </BrowserFrame>
  )
}

function Sidebar() {
  return (
    <aside className="hidden w-56 shrink-0 flex-col border-r border-app-border bg-app-sidebar p-2 md:flex">
      <div className="flex items-center gap-2 rounded-md p-2">
        <span className="flex size-7 items-center justify-center rounded-md bg-primary text-xs font-semibold text-primary-foreground">
          A
        </span>
        <span className="grid flex-1 leading-tight">
          <span className="font-semibold">Acme</span>
          <span className="text-xs text-muted-foreground">4 members</span>
        </span>
        <ChevronsUpDownIcon className="size-4 text-muted-foreground" />
      </div>
      <div className="mt-2 flex items-center justify-between px-2 py-1.5 text-xs font-medium text-muted-foreground">
        Agents
        <PlusIcon className="size-4" />
      </div>
      <ul className="grid gap-0.5">
        {sidebarAgents.map((agent, index) => (
          <li
            key={agent.key}
            className={`flex items-center gap-2 rounded-md px-2 py-1.5 ${index === 0 ? 'bg-app-muted font-medium' : ''}`}
          >
            <AgentAvatar agent={agent.key} className="size-5" />
            <span className="flex-1 truncate">{agent.name}</span>
            {agent.note === 'question' && <MessageCircleQuestionIcon className="size-3.5 text-amber-500" />}
            {agent.note === 'unread' && <span className="size-1.5 rounded-full bg-sky-500" />}
            {agent.status === 'working' && <span className="size-1.5 animate-pulse rounded-full bg-emerald-500" />}
          </li>
        ))}
      </ul>
      <div className="mt-auto flex items-center gap-2 rounded-md p-2">
        <span className="flex size-7 items-center justify-center rounded-full bg-brand/80 text-xs font-semibold text-white">
          GR
        </span>
        <span className="grid min-w-0 flex-1 leading-tight">
          <span className="truncate font-medium">Giulia Rossi</span>
          <span className="truncate text-xs text-muted-foreground">giulia@acme.dev</span>
        </span>
      </div>
    </aside>
  )
}

function ChatHeader() {
  return (
    <div className="flex h-12 shrink-0 items-center gap-3 border-b border-app-border px-4">
      <PanelLeftIcon className="size-4 text-muted-foreground" />
      <span className="h-4 w-px bg-app-border" />
      <AgentAvatar agent="release" className="size-6" />
      <span className="font-medium">Release captain</span>
      <StatusBadge status="working" />
      <span className="ml-auto hidden items-center gap-2 sm:flex">
        <span className="rounded-md border border-app-border px-2 py-1 font-mono text-[11px] text-muted-foreground">
          anthropic/claude-sonnet-5-5
        </span>
        <span className="inline-flex items-center gap-1.5 rounded-md border border-app-border px-2 py-1 text-xs">
          <MonitorIcon className="size-3.5" /> Computer
        </span>
      </span>
    </div>
  )
}

function TriggerMarker() {
  return (
    <p className="flex min-w-0 items-center gap-2 text-xs text-muted-foreground">
      <ClockIcon className="size-3.5 shrink-0" />
      <span className="truncate">
        Ran schedule <span className="font-medium text-foreground">Weekday standup</span>
        <span className="hidden text-muted-foreground/70 sm:inline"> · Mon-Fri 09:00 Europe/Rome</span>
      </span>
    </p>
  )
}

function AssistantText({ children }: { children: ReactNode }) {
  return <p className="leading-relaxed">{children}</p>
}

function ToolTrace({ icon, children }: { icon: ReactNode; children: ReactNode }) {
  return (
    <div className="flex items-center gap-2 text-xs text-muted-foreground">
      {icon}
      <span className="truncate">{children}</span>
      <ChevronRightIcon className="ml-auto size-3.5 shrink-0" />
    </div>
  )
}

function Question() {
  return (
    <div className="grid gap-3 rounded-xl border border-amber-500/40 bg-amber-500/5 p-4">
      <p className="flex items-start gap-2 font-medium">
        <MessageCircleQuestionIcon className="mt-0.5 size-4 shrink-0 text-amber-500" />
        Ship v2.4.0 to staging now, or wait for the bisect?
      </p>
      <div className="flex flex-wrap gap-2">
        <span className="rounded-md bg-primary px-3 py-1.5 text-xs font-medium text-primary-foreground">Ship now</span>
        <span className="rounded-md border border-app-border px-3 py-1.5 text-xs font-medium">Wait for the bisect</span>
      </div>
    </div>
  )
}

function Composer() {
  return (
    <div className="shrink-0 px-5 pb-4">
      <div className="mx-auto flex max-w-2xl items-end gap-2 rounded-2xl border border-app-border bg-app p-2 pl-4 shadow-xs">
        <span className="flex-1 py-1.5 text-muted-foreground">Message Release captain…</span>
        <span className="flex size-8 items-center justify-center rounded-full bg-primary text-primary-foreground">
          <ArrowUpIcon className="size-4" />
        </span>
      </div>
    </div>
  )
}
