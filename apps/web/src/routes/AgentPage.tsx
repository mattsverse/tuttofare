import {
  type Agent,
  deleteAgentMutation,
  getAgentOptions,
  getComputerOptions,
  getComputerQueryKey,
  getAgentQueryKey,
  listAgentsQueryKey,
  problemMessage,
  startAgentMutation,
  stopAgentMutation,
} from '@tuttofare/api'
import { useMutation, useQuery } from '@tanstack/react-query'
import { useState } from 'react'
import { Navigate, useNavigate, useParams, useSearchParams } from 'react-router'
import { toast } from 'sonner'
import { AgentChat } from '@/components/AgentChat'
import { ComputerScreen } from '@/components/ComputerScreen'
import { AgentPanel } from '@/components/AgentPanel'
import { AgentHeader, PowerButton } from '@/components/AgentHeader'
import { SubagentsTray, SubtaskBanner } from '@/components/Subagents'
import { SpaceLink } from '@/components/SpaceLink'
import { queryClient } from '@/lib/query'
import { useSpaceId, useSpaceLink } from '@/lib/space'
import { PageBody, PageHeader } from '@/routes/AppLayout'

export function AgentPage() {
  const { id = '' } = useParams()
  const spaceId = useSpaceId()
  const agent = useQuery(getAgentOptions({ path: { id } }))
  if (agent.isError) {
    return (
      <>
        <PageHeader />
        <PageBody>
          <p className="text-sm text-destructive">
            {problemMessage(agent.error)}{' '}
            <SpaceLink to="" className="underline underline-offset-4">
              Back to agents
            </SpaceLink>
          </p>
        </PageBody>
      </>
    )
  }
  if (!agent.data) return <PageHeader />
  // A link that names another of the person's spaces: show the agent in its own.
  if (agent.data.space_id !== spaceId) return <Navigate to={`/s/${agent.data.space_id}/agents/${id}`} replace />
  // Keyed, so switching agents starts a fresh chat and closes the details panel.
  return <AgentView key={agent.data.id} agent={agent.data} />
}

function onAgentChanged(agent: Agent) {
  queryClient.setQueryData(getAgentQueryKey({ path: { id: agent.id } }), agent)
  void queryClient.invalidateQueries({ queryKey: listAgentsQueryKey({ path: { space_id: agent.space_id } }) })
  // Whether Teach is available depends on the agent running and on its model.
  void queryClient.invalidateQueries({ queryKey: getComputerQueryKey({ path: { id: agent.id } }) })
}

function AgentView({ agent }: { agent: Agent }) {
  const [panelOpen, setPanelOpen] = useState(false)
  const navigate = useNavigate()
  const link = useSpaceLink()
  // `?screen` opens the computer's screen; `?screen=control` also takes control, as answering the
  // agent's request for a person does.
  const [params, setParams] = useSearchParams()
  const screen = params.get('screen')
  const setScreen = (value: 'watch' | 'control' | null) =>
    setParams(
      (current) => {
        const next = new URLSearchParams(current)
        if (value) next.set('screen', value)
        else next.delete('screen')
        return next
      },
      { replace: true },
    )
  // Sub-agents use their top agent's computer, shown on that agent's page, unless they have their own.
  const ownComputer = !agent.subtask || agent.subtask.computer === 'separate'
  const computer = useQuery({ ...getComputerOptions({ path: { id: agent.id } }), enabled: ownComputer })
  const takeoverPending = agent.status.pending_input.some((request) => request.kind === 'takeover')

  const start = useMutation({ ...startAgentMutation(), onSuccess: onAgentChanged })
  const stop = useMutation({ ...stopAgentMutation(), onSuccess: onAgentChanged })
  const remove = useMutation({
    ...deleteAgentMutation(),
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: listAgentsQueryKey({ path: { space_id: agent.space_id } }) })
      toast.success(`Deleted ${agent.name}`)
      // A deleted sub-agent's way back is its parent.
      void navigate(link(agent.subtask ? `/agents/${agent.subtask.parent_id}` : ''))
    },
  })
  const path = { path: { id: agent.id } }
  const running = agent.desired_state === 'running'
  const power = (
    <PowerButton
      running={running}
      pending={running ? stop.isPending : start.isPending}
      onClick={() => (running ? stop.mutate(path) : start.mutate(path))}
    />
  )

  return (
    <div className="flex min-h-0 flex-1">
      <div className="flex min-w-0 flex-1 flex-col">
        <AgentHeader agent={agent} power={power} panelOpen={panelOpen} onTogglePanel={() => setPanelOpen((open) => !open)} />

        {agent.status.last_error && agent.status.state !== 'running' && (
          <div role="alert" className="mx-4 mt-4 rounded-lg border border-destructive/30 bg-destructive/5 p-3 text-sm">
            <p className="font-medium text-destructive">
              {agent.status.state === 'backoff' ? 'The agent failed and will retry shortly.' : 'The agent failed.'}
            </p>
            <pre className="mt-1 max-h-40 overflow-auto text-xs whitespace-pre-wrap text-muted-foreground">
              {agent.status.last_error}
            </pre>
          </div>
        )}

        {agent.subtask ? <SubtaskBanner agent={agent} /> : <SubagentsTray agent={agent} />}

        <AgentChat agent={agent} onTakeOver={() => setScreen('control')} />
      </div>
      {computer.data?.computer && (
        <ComputerScreen
          agentId={agent.id}
          agentName={agent.name}
          mode={computer.data.computer.screen}
          control={agent.status.control}
          takeoverPending={takeoverPending}
          open={screen != null}
          takeOnOpen={screen === 'control'}
          teach={computer.data.teach}
          onOpenChange={(open) => setScreen(open ? 'watch' : null)}
        />
      )}

      <AgentPanel
        agent={agent}
        open={panelOpen}
        onOpenChange={setPanelOpen}
        onSaved={onAgentChanged}
        power={power}
        onOpenScreen={() => setScreen('watch')}
        onDelete={() => {
          if (confirm(`Delete ${agent.name}, its files and its conversation? This cannot be undone.`)) {
            remove.mutate(path)
          }
        }}
      />
    </div>
  )
}
