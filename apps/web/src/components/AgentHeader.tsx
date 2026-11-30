import type { Agent } from '@tuttofare/api'
import { PanelRightIcon, PowerIcon, PowerOffIcon } from 'lucide-react'
import type { ReactNode } from 'react'
import { AgentAvatar } from '@/components/AgentAvatar'
import { AgentStatusBadge } from '@/components/AgentStatusBadge'
import { ParentCrumb } from '@/components/Subagents'
import { Button } from '@/components/ui/button'
import { cn } from '@/lib/utils'
import { PageHeader } from '@/routes/AppLayout'

/**
 * An agent page's header: its parent (for sub-agents), name, model and status, and `power` with the
 * details toggle. In a narrow header (below 36rem, whatever takes the rest of the window) the name
 * and model stack and the parent, status and power button shrink to icons, so a sub-agent's model,
 * which can differ from its parent's, stays visible.
 */
export function AgentHeader({
  agent,
  power,
  panelOpen,
  onTogglePanel,
}: {
  agent: Agent
  power: ReactNode
  panelOpen: boolean
  onTogglePanel: () => void
}) {
  const subagent = agent.subtask != null
  return (
    <PageHeader>
      <ParentCrumb agent={agent} />
      <button
        type="button"
        onClick={onTogglePanel}
        // A sub-agent's keeps room for its avatar, name, model and status (stacked, then in a row), so
        // the parent crumb gives way rather than them.
        className={cn(
          'flex min-w-0 flex-1 items-center gap-2 rounded-md text-left outline-none focus-visible:ring-2 focus-visible:ring-ring/50 @xl/header:gap-3',
          subagent && 'min-w-30 @xl/header:min-w-60',
        )}
        title={agent.description || undefined}
      >
        <AgentAvatar avatar={agent.avatar} className="size-7 shrink-0" />
        <div className="flex min-w-0 flex-col @xl/header:flex-row @xl/header:items-center @xl/header:gap-3">
          <h1
            className={cn(
              'truncate leading-tight font-semibold @max-xl/header:text-sm',
              subagent && '@xl/header:min-w-12',
            )}
          >
            {agent.name}
          </h1>
          <span
            data-agent-model
            title={agent.model}
            className={cn(
              'truncate text-sm text-muted-foreground @max-xl/header:text-xs',
              subagent ? 'min-w-16' : 'hidden @xl/header:inline',
            )}
          >
            {agent.model}
          </span>
        </div>
        <AgentStatusBadge status={agent.status} className="shrink-0" labelClassName={cn(subagent && '@max-xl/header:sr-only')} />
      </button>
      <div className="flex shrink-0 gap-2">
        {power}
        <Button
          variant={panelOpen ? 'secondary' : 'ghost'}
          size="icon-sm"
          onClick={onTogglePanel}
          aria-label={panelOpen ? 'Hide details' : 'Show details'}
          aria-pressed={panelOpen}
          title="Details and settings"
        >
          <PanelRightIcon />
        </Button>
      </div>
    </PageHeader>
  )
}

/** Starts or stops the agent: a labelled button, or only an icon in a narrow header. */
export function PowerButton({ running, pending, onClick }: { running: boolean; pending: boolean; onClick: () => void }) {
  const label = running ? (pending ? 'Stopping…' : 'Stop agent') : 'Start agent'
  const Icon = running ? PowerOffIcon : PowerIcon
  return (
    <Button
      variant={running ? 'outline' : 'default'}
      size="sm"
      onClick={onClick}
      disabled={pending}
      title={label}
      className="@max-xl/header:size-7 @max-xl/header:px-0"
    >
      {/* Only inside a narrow header: elsewhere, such as the details panel, the label shows alone. */}
      <Icon className="hidden @max-xl/header:block" aria-hidden />
      <span className="@max-xl/header:sr-only">{label}</span>
    </Button>
  )
}
