import type { AgentStatus } from '@tuttofare/api'
import { cn } from '@/lib/utils'

const labels: Record<AgentStatus['state'], string> = {
  stopped: 'Stopped',
  starting: 'Starting',
  running: 'Running',
  backoff: 'Restarting',
}

const dots: Record<AgentStatus['state'], string> = {
  stopped: 'bg-muted-foreground/50',
  starting: 'bg-amber-500 animate-pulse',
  running: 'bg-emerald-500',
  backoff: 'bg-amber-500',
}

export function AgentStatusBadge({ status, className }: { status: AgentStatus; className?: string }) {
  const working = status.state === 'running' && status.busy
  return (
    <span className={cn('inline-flex items-center gap-1.5 text-xs text-muted-foreground', className)}>
      <span className={cn('size-2 rounded-full', dots[status.state], working && 'animate-pulse')} aria-hidden />
      {working ? 'Working' : labels[status.state]}
    </span>
  )
}
