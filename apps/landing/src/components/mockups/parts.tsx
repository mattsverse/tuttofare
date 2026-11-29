// Small pieces the mockups share. They copy the app's look (apps/web) with static data: nothing here
// talks to a server.
import type { ReactNode } from 'react'
import avatars from 'virtual:mock-avatars'

export type AgentKey = keyof typeof avatars

/** A browser window around a mockup. `label` describes the picture for screen readers. */
export function BrowserFrame({
  url,
  label,
  className = '',
  children,
}: {
  url: string
  label: string
  className?: string
  children: ReactNode
}) {
  return (
    <figure
      role="img"
      aria-label={label}
      className={`overflow-hidden rounded-xl border border-app-border bg-app text-[13px] text-foreground shadow-2xl shadow-black/10 ring-1 ring-black/5 dark:shadow-black/40 ${className}`}
    >
      <div aria-hidden className="flex h-9 items-center gap-2 border-b border-app-border bg-app-sidebar px-3">
        <span className="flex gap-1.5">
          <span className="size-2.5 rounded-full bg-[#ff5f57]" />
          <span className="size-2.5 rounded-full bg-[#febc2e]" />
          <span className="size-2.5 rounded-full bg-[#28c840]" />
        </span>
        <span className="mx-auto h-5 w-full max-w-80 min-w-0 truncate rounded-md bg-app-muted px-3 text-center font-mono text-[10.5px] leading-5 text-muted-foreground">
          {url}
        </span>
        <span className="w-10" />
      </div>
      <div aria-hidden>{children}</div>
    </figure>
  )
}

/** A card-sized panel of the app, for the smaller feature mockups. */
export function Panel({ label, className = '', children }: { label: string; className?: string; children: ReactNode }) {
  return (
    <figure
      role="img"
      aria-label={label}
      className={`overflow-hidden rounded-xl border border-app-border bg-app text-[13px] text-foreground shadow-xl shadow-black/5 dark:shadow-black/30 ${className}`}
    >
      <div aria-hidden>{children}</div>
    </figure>
  )
}

export function AgentAvatar({ agent, className = 'size-7' }: { agent: AgentKey; className?: string }) {
  return (
    <span className={`inline-flex shrink-0 overflow-hidden rounded-full bg-app-muted ${className}`}>
      <img src={avatars[agent]} alt="" className="size-full" draggable={false} />
    </span>
  )
}

export type Status = 'working' | 'running' | 'starting' | 'stopped'

const dots: Record<Status, string> = {
  working: 'bg-emerald-500 animate-pulse',
  running: 'bg-emerald-500',
  starting: 'bg-amber-500 animate-pulse',
  stopped: 'bg-muted-foreground/50',
}

const labels: Record<Status, string> = {
  working: 'Working',
  running: 'Running',
  starting: 'Starting',
  stopped: 'Stopped',
}

export function StatusBadge({ status }: { status: Status }) {
  return (
    <span className="inline-flex items-center gap-1.5 text-xs text-muted-foreground">
      <span className={`size-2 rounded-full ${dots[status]}`} />
      {labels[status]}
    </span>
  )
}

export function Kbd({ children }: { children: ReactNode }) {
  return (
    <code className="rounded border border-app-border bg-app-muted px-1 py-px font-mono text-[11px]">{children}</code>
  )
}
