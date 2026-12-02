import { type Agent, problemMessage, updateAgentMutation } from '@tuttofare/api'
import { useMutation } from '@tanstack/react-query'
import { ChevronDownIcon, XIcon } from 'lucide-react'
import { toast } from 'sonner'
import { AgentAvatar } from '@/components/AgentAvatar'
import { AgentComputer } from '@/components/AgentComputer'
import { AgentChannels } from '@/components/AgentChannels'
import { AgentConnectors } from '@/components/AgentConnectors'
import { AgentMemories } from '@/components/AgentMemories'
import { AgentSkills } from '@/components/AgentSkills'
import { AgentFields } from '@/components/AgentFields'
import { AgentModel, SubagentModel } from '@/components/AgentModel'
import { readAgentFields } from '@/lib/agent-fields'
import { AgentStatusBadge } from '@/components/AgentStatusBadge'
import { Triggers } from '@/components/Triggers'
import { Button } from '@/components/ui/button'
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from '@/components/ui/collapsible'
import { Sheet, SheetContent, SheetTitle } from '@/components/ui/sheet'
import { useMediaQuery } from '@/hooks/use-mobile'

interface AgentPanelProps {
  agent: Agent
  open: boolean
  onOpenChange: (open: boolean) => void
  onSaved: (agent: Agent) => void
  onDelete: () => void
  /** Start or stop control, shared with the page header. */
  power: React.ReactNode
  /** Opens the computer's screen. */
  onOpenScreen: () => void
}

/** The agent's details, triggers, computer and settings: docked right of the chat, or a sheet on small screens. */
/**
 * Below 1024px the panel is a sheet over the page: docked beside the sidebar it would leave the
 * conversation, header included, too narrow to use.
 */
const SHEET_QUERY = '(max-width: 1023px)'

export function AgentPanel({ open, onOpenChange, ...props }: AgentPanelProps) {
  const asSheet = useMediaQuery(SHEET_QUERY)
  if (asSheet) {
    return (
      <Sheet open={open} onOpenChange={onOpenChange}>
        <SheetContent side="right" showCloseButton={false} className="w-full gap-0 p-0 sm:max-w-md">
          <PanelBody {...props} onClose={() => onOpenChange(false)} />
        </SheetContent>
      </Sheet>
    )
  }
  if (!open) return null
  return (
    <aside aria-label={`${props.agent.name} details`} className="flex w-96 shrink-0 flex-col border-l bg-background">
      <PanelBody {...props} onClose={() => onOpenChange(false)} />
    </aside>
  )
}

function PanelBody({
  agent,
  onSaved,
  onDelete,
  power,
  onOpenScreen,
  onClose,
}: Omit<AgentPanelProps, 'open' | 'onOpenChange'> & { onClose: () => void }) {
  const asSheet = useMediaQuery(SHEET_QUERY)
  const Title = asSheet ? SheetTitle : 'h2'
  return (
    <>
      <div className="flex h-14 shrink-0 items-center justify-end px-3">
        <Button variant="ghost" size="icon-sm" onClick={onClose} aria-label="Close details">
          <XIcon />
        </Button>
      </div>
      <div className="min-h-0 flex-1 overflow-y-auto px-5 pb-8">
        <div className="grid justify-items-center gap-2 text-center">
          <AgentAvatar avatar={agent.avatar} className="size-20" />
          <Title className="text-xl font-semibold">{agent.name}</Title>
          {agent.description && <p className="text-sm text-muted-foreground">{agent.description}</p>}
          <div className="mt-1 flex items-center gap-3">
            <AgentStatusBadge status={agent.status} />
            {power}
          </div>
        </div>

        <section className="mt-8">
          <AgentModel agent={agent} onSaved={onSaved} />
        </section>

        {agent.subtask?.computer === 'separate' ? (
          <>
            <p className="mt-8 text-sm text-muted-foreground">
              A sub-agent on a separate computer: it works only on a computer of its own, deleted with it, and uses the
              connectors of the agent that started it. Its last message goes to that agent as its report, with a copy of
              /root/outputs from its computer.
            </p>
            <section className="mt-8">
              <AgentComputer agentId={agent.id} onOpenScreen={onOpenScreen} />
            </section>
          </>
        ) : agent.subtask ? (
          <p className="mt-8 text-sm text-muted-foreground">
            A sub-agent: it shares the working directory and computer of the agent that started it, and uses that
            agent's connectors and skills. Its last message goes to that agent as its report.
          </p>
        ) : (
          <>
            <section className="mt-8">
              <SubagentModel agent={agent} onSaved={onSaved} />
            </section>

            <section className="mt-8">
              <Triggers agentId={agent.id} />
            </section>

            <section className="mt-8">
              <AgentConnectors agentId={agent.id} running={agent.desired_state === 'running'} />
            </section>

            <section className="mt-8">
              <AgentSkills agentId={agent.id} />
            </section>

            <section className="mt-8">
              <AgentMemories agentId={agent.id} />
            </section>

            <section className="mt-8">
              <AgentChannels agentId={agent.id} />
            </section>

            <section className="mt-8">
              <AgentComputer agentId={agent.id} onOpenScreen={onOpenScreen} />
            </section>
          </>
        )}

        <Collapsible className="mt-8">
          <CollapsibleTrigger className="group flex items-center gap-1 text-sm font-medium text-muted-foreground hover:text-foreground">
            Settings
            <ChevronDownIcon className="size-4 transition-transform group-data-[panel-open]:rotate-180" />
          </CollapsibleTrigger>
          <CollapsibleContent>
            <SettingsForm agent={agent} onSaved={onSaved} onDelete={onDelete} />
          </CollapsibleContent>
        </Collapsible>
      </div>
    </>
  )
}

function SettingsForm({ agent, onSaved, onDelete }: { agent: Agent; onSaved: (agent: Agent) => void; onDelete: () => void }) {
  const update = useMutation({
    ...updateAgentMutation(),
    onSuccess: (updated) => {
      onSaved(updated)
      toast.success('Saved')
    },
  })
  return (
    <form
      className="mt-4 grid gap-4"
      onSubmit={(event) => {
        event.preventDefault()
        // The model has its own picker above, which saves on its own: `null` keeps it.
        update.mutate({ path: { id: agent.id }, body: { ...readAgentFields(event.currentTarget), model: null } })
      }}
    >
      <AgentFields defaults={agent} subagent={agent.subtask != null} withModel={false} />
      <p className="text-xs text-muted-foreground">
        Changing the instructions, or turning sub-agents on or off, restarts a running agent. The conversation is kept. The agent can change
        its own description and avatar.
      </p>
      {update.isError && (
        <p role="alert" className="text-sm text-destructive">
          {problemMessage(update.error)}
        </p>
      )}
      <div className="flex gap-2">
        <Button type="submit" disabled={update.isPending}>
          Save
        </Button>
        <Button type="button" variant="destructive" className="ml-auto" onClick={onDelete}>
          Delete agent
        </Button>
      </div>
    </form>
  )
}
