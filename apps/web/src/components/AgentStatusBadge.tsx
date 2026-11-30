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

/** `labelClassName` styles the text next to the dot, such as `max-sm:sr-only` to keep only the dot. */
export function AgentStatusBadge({
  status,
  className,
  labelClassName,
}: {
  status: AgentStatus
  className?: string
  labelClassName?: string
}) {
  const working = status.state === 'running' && status.busy
  return (
    <span className={cn('inline-flex items-center gap-1.5 text-xs text-muted-foreground', className)}>
      <span className={cn('size-2 rounded-full', dots[status.state], working && 'animate-pulse')} aria-hidden />
      <span className={labelClassName}>{working ? 'Working' : labels[status.state]}</span>
    </span>
  )
}
