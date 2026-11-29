import {
  BookOpenIcon,
  BugIcon,
  CalendarIcon,
  CheckIcon,
  CircleXIcon,
  ClockIcon,
  CopyIcon,
  EyeIcon,
  GlobeIcon,
  LoaderCircleIcon,
  LockIcon,
  MousePointer2Icon,
  PlugIcon,
  SearchIcon,
  TerminalIcon,
  WebhookIcon,
} from 'lucide-react'
import type { ReactNode } from 'react'
import { AgentAvatar, type AgentKey, BrowserFrame, Panel } from './parts'

/** An agent's computer: a Linux desktop that people watch and can take over. */
export function ComputerMockup() {
  return (
    <BrowserFrame
      url="agents.acme.dev/s/acme/agents/market-research"
      label="An agent's computer: a Linux desktop with a browser and a terminal, shown view-only with a Take control button."
    >
      <div className="flex items-center gap-2 border-b border-app-border px-3 py-2 text-xs">
        <AgentAvatar agent="research" className="size-5" />
        <span className="font-medium">Computer</span>
        <span className="hidden text-muted-foreground sm:inline">Docker · tuttofare-desktop</span>
        <span className="ml-auto hidden items-center gap-1 text-muted-foreground sm:inline-flex">
          <EyeIcon className="size-3.5" /> View only
        </span>
        <span className="ml-auto inline-flex items-center gap-1 rounded-md bg-primary px-2 py-1 font-medium whitespace-nowrap text-primary-foreground sm:ml-0">
          <MousePointer2Icon className="size-3" /> Take control
        </span>
      </div>
      <div className="relative aspect-[16/10] bg-gradient-to-br from-sky-900 via-slate-800 to-indigo-950 p-3">
        <div className="absolute inset-x-0 top-0 flex h-5 items-center gap-3 bg-black/50 px-2 text-[10px] text-white/80">
          <span className="font-semibold">Applications</span>
          <span>Places</span>
          <span className="ml-auto font-mono">09:14</span>
        </div>
        <div className="absolute top-8 left-4 w-[64%] overflow-hidden rounded-md bg-white text-[10px] text-zinc-800 shadow-2xl">
          <div className="flex items-center gap-1.5 bg-zinc-200 px-2 py-1">
            <GlobeIcon className="size-3 text-zinc-500" />
            <span className="flex-1 truncate rounded bg-white px-1.5 py-0.5 font-mono text-[9px] text-zinc-500">
              https://example.org/pricing
            </span>
          </div>
          <div className="grid gap-2 p-3">
            <div className="h-2.5 w-1/2 rounded bg-zinc-800" />
            <div className="h-1.5 w-5/6 rounded bg-zinc-300" />
            <div className="h-1.5 w-2/3 rounded bg-zinc-300" />
            <div className="mt-1 grid grid-cols-3 gap-2">
              {['Starter', 'Team', 'Scale'].map((plan, index) => (
                <div
                  key={plan}
                  className={`grid gap-1 rounded border p-2 ${index === 1 ? 'border-sky-500 ring-2 ring-sky-500/30' : 'border-zinc-200'}`}
                >
                  <span className="font-semibold">{plan}</span>
                  <span className="h-1.5 w-2/3 rounded bg-zinc-300" />
                  <span className="h-1.5 w-1/2 rounded bg-zinc-200" />
                </div>
              ))}
            </div>
          </div>
        </div>
        <div className="absolute right-4 bottom-4 w-[48%] overflow-hidden rounded-md bg-zinc-950/95 font-mono text-[9.5px] leading-relaxed text-zinc-300 shadow-2xl ring-1 ring-white/10">
          <div className="bg-zinc-800 px-2 py-0.5 text-[9px] text-zinc-400">root@computer: ~</div>
          <div className="p-2">
            <p>
              <span className="text-emerald-400">$</span> python3 compare.py --plans 3
            </p>
            <p className="text-zinc-500">fetched 14 competitor pages</p>
            <p className="text-zinc-500">wrote report.csv (42 rows)</p>
            <p>
              <span className="text-emerald-400">$</span> <span className="animate-pulse">▍</span>
            </p>
          </div>
        </div>
      </div>
    </BrowserFrame>
  )
}

/** Schedules and webhooks that message an agent without a person. */
export function TriggersMockup() {
  return (
    <Panel label="Triggers: two schedules and a webhook for the Release captain agent, with their last runs.">
      <div className="flex items-center gap-2 border-b border-app-border px-4 py-3">
        <AgentAvatar agent="release" className="size-5" />
        <span className="font-medium">Triggers</span>
        <span className="ml-auto text-xs text-muted-foreground">Release captain</span>
      </div>
      <ul className="divide-y divide-app-border">
        <TriggerRow
          icon={<CalendarIcon className="size-4" />}
          name="Weekday standup"
          detail="Mon-Fri 09:00 · Europe/Rome"
          result={<Result ok>Ran 2 h ago</Result>}
        />
        <TriggerRow
          icon={<ClockIcon className="size-4" />}
          name="Friday changelog"
          detail="Fri 16:30 · Europe/Rome"
          result={<Result ok>Ran last week</Result>}
        />
        <TriggerRow
          icon={<WebhookIcon className="size-4" />}
          name="CI failed"
          detail={
            <span className="inline-flex items-center gap-1 font-mono">
              /api/v1/hooks/••••••3f9a <CopyIcon className="size-3" />
            </span>
          }
          result={<Result ok>Received 11 min ago</Result>}
        />
      </ul>
    </Panel>
  )
}

function TriggerRow({
  icon,
  name,
  detail,
  result,
}: {
  icon: ReactNode
  name: string
  detail: ReactNode
  result: ReactNode
}) {
  return (
    <li className="flex items-center gap-3 px-4 py-3">
      <span className="flex size-8 items-center justify-center rounded-lg bg-app-muted text-muted-foreground">{icon}</span>
      <span className="grid min-w-0 flex-1 leading-tight">
        <span className="font-medium">{name}</span>
        <span className="truncate text-xs text-muted-foreground">{detail}</span>
      </span>
      {result}
    </li>
  )
}

function Result({ ok, children }: { ok: boolean; children: ReactNode }) {
  return (
    <span className="hidden items-center gap-1 text-xs text-muted-foreground sm:inline-flex">
      {ok ? <CheckIcon className="size-3.5 text-emerald-500" /> : <CircleXIcon className="size-3.5 text-red-500" />}
      {children}
    </span>
  )
}

const connectors: { icon: ReactNode; name: string; auth: string; on: boolean }[] = [
  { icon: <BugIcon className="size-4" />, name: 'Issue tracker', auth: 'OAuth · signed in', on: true },
  { icon: <BookOpenIcon className="size-4" />, name: 'Team wiki', auth: 'OAuth · signed in', on: true },
  { icon: <SearchIcon className="size-4" />, name: 'Web search', auth: 'API key header', on: false },
  { icon: <PlugIcon className="size-4" />, name: 'Internal MCP', auth: 'No sign-in', on: true },
]

/** MCP connectors: added once per space, switched on per agent. */
export function ConnectorsMockup() {
  return (
    <Panel label="Connectors for an agent: four MCP servers, three switched on. Credentials stay on the server.">
      <div className="flex items-center gap-2 border-b border-app-border px-4 py-3">
        <AgentAvatar agent="support" className="size-5" />
        <span className="font-medium">Connectors</span>
        <span className="ml-auto inline-flex items-center gap-1 text-xs text-muted-foreground">
          <LockIcon className="size-3" /> Credentials stay on the server
        </span>
      </div>
      <ul className="divide-y divide-app-border">
        {connectors.map((connector) => (
          <li key={connector.name} className="flex items-center gap-3 px-4 py-3">
            <span className="flex size-8 items-center justify-center rounded-lg border border-app-border">
              {connector.icon}
            </span>
            <span className="grid flex-1 leading-tight">
              <span className="font-medium">{connector.name}</span>
              <span className="text-xs text-muted-foreground">{connector.auth}</span>
            </span>
            <Switch on={connector.on} />
          </li>
        ))}
      </ul>
    </Panel>
  )
}

function Switch({ on }: { on: boolean }) {
  return (
    <span className={`flex h-5 w-9 items-center rounded-full p-0.5 ${on ? 'bg-primary' : 'bg-app-muted'}`}>
      <span className={`size-4 rounded-full bg-app shadow-sm transition-transform ${on ? 'translate-x-4' : ''}`} />
    </span>
  )
}

const helpers: { key: AgentKey; name: string; task: string; state: 'working' | 'done' | 'failed' }[] = [
  { key: 'tests', name: 'Flaky tests', task: 'Bisect the last 12 commits for e2e/checkout', state: 'working' },
  { key: 'docs', name: 'Changelog', task: 'Draft release notes for v2.4.0', state: 'done' },
  { key: 'research', name: 'Deps audit', task: 'List outdated packages with breaking changes', state: 'working' },
]

/** Sub-agents an agent starts for work that would block it. */
export function SubagentsMockup() {
  return (
    <Panel label="Sub-agents: Release captain has three helpers, two working and one done with its report delivered.">
      <div className="flex items-center gap-2 border-b border-app-border px-4 py-3">
        <AgentAvatar agent="release" className="size-5" />
        <span className="font-medium">Release captain</span>
        <span className="ml-auto text-xs text-muted-foreground">3 of 5 sub-agents</span>
      </div>
      <ul className="relative grid gap-2 p-4 pl-9">
        <span className="absolute top-4 bottom-8 left-[1.4rem] w-px bg-app-border" />
        {helpers.map((helper) => (
          <li key={helper.name} className="relative flex items-center gap-3 rounded-lg border border-app-border p-2.5">
            <span className="absolute top-1/2 -left-[0.95rem] h-px w-3.5 bg-app-border" />
            <AgentAvatar agent={helper.key} className="size-6" />
            <span className="grid min-w-0 flex-1 leading-tight">
              <span className="font-medium">{helper.name}</span>
              <span className="truncate text-xs text-muted-foreground">{helper.task}</span>
            </span>
            {helper.state === 'working' && <LoaderCircleIcon className="size-4 animate-spin text-muted-foreground" />}
            {helper.state === 'done' && <CheckIcon className="size-4 text-emerald-500" />}
          </li>
        ))}
      </ul>
    </Panel>
  )
}

const providers = [
  { name: 'Anthropic', detail: 'ANTHROPIC_API_KEY', connected: true },
  { name: 'OpenAI', detail: 'OPENAI_API_KEY', connected: true },
  { name: 'OpenRouter', detail: 'OPENROUTER_API_KEY', connected: false },
  { name: 'Lab GPU', detail: 'OpenAI-compatible · http://10.0.0.7:8000/v1', connected: true },
]

/** Model providers: pi's built-in ones by API key, and your own OpenAI-compatible endpoints. */
export function ModelsMockup() {
  return (
    <Panel label="Model providers for a space: Anthropic, OpenAI and a self-hosted OpenAI-compatible endpoint connected, OpenRouter not yet.">
      <div className="flex items-center gap-2 border-b border-app-border px-4 py-3">
        <TerminalIcon className="size-4 text-muted-foreground" />
        <span className="font-medium">Providers</span>
        <span className="ml-auto text-xs text-muted-foreground">Keys encrypted per space</span>
      </div>
      <ul className="divide-y divide-app-border">
        {providers.map((provider) => (
          <li key={provider.name} className="flex items-center gap-3 px-4 py-2.5">
            <span className="grid min-w-0 flex-1 leading-tight">
              <span className="font-medium">{provider.name}</span>
              <span className="truncate font-mono text-[11px] text-muted-foreground">{provider.detail}</span>
            </span>
            {provider.connected ? (
              <span className="inline-flex items-center gap-1 text-xs text-emerald-600 dark:text-emerald-400">
                <CheckIcon className="size-3.5" /> Connected
              </span>
            ) : (
              <span className="rounded-md border border-app-border px-2 py-1 text-xs font-medium">Add key</span>
            )}
          </li>
        ))}
      </ul>
    </Panel>
  )
}
