import { createAgentMutation, listAgentsOptions, listAgentsQueryKey, problemMessage } from '@tuttofare/api'
import { useMutation, useQuery } from '@tanstack/react-query'
import { useNavigate, useSearchParams } from 'react-router'
import { AgentFields } from '@/components/AgentFields'
import { readAgentFields } from '@/lib/agent-fields'
import { AgentAvatar } from '@/components/AgentAvatar'
import { AgentStatusBadge } from '@/components/AgentStatusBadge'
import { SpaceLink } from '@/components/SpaceLink'
import { Button } from '@/components/ui/button'
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from '@/components/ui/card'
import { queryClient } from '@/lib/query'
import { useSpaceLink, useSpacePath } from '@/lib/space'

export function AgentsPage() {
  // Statuses arrive on the stream AppLayout keeps open.
  const agents = useQuery(listAgentsOptions(useSpacePath()))
  // `?new` opens the form, so the sidebar's "New agent" can link here.
  const [params, setParams] = useSearchParams()
  const creating = params.has('new')
  const setCreating = (value: boolean) => setParams(value ? { new: '' } : {}, { replace: true })

  return (
    <div className="grid gap-6">
      <div className="flex items-center justify-between gap-4">
        <h1 className="text-2xl font-semibold">Agents</h1>
        {!creating && <Button onClick={() => setCreating(true)}>New agent</Button>}
      </div>
      {creating && <NewAgentCard onCancel={() => setCreating(false)} />}
      {agents.isError && <p className="text-sm text-destructive">{problemMessage(agents.error)}</p>}
      {agents.data?.length === 0 && !creating && (
        <Card>
          <CardHeader>
            <CardTitle>No agents yet</CardTitle>
            <CardDescription>
              An agent is a pi process that keeps running, with its own files and conversation. Create one to start.
            </CardDescription>
          </CardHeader>
        </Card>
      )}
      <div className="grid gap-3">
        {agents.data?.map((agent) => (
          <SpaceLink
            key={agent.id}
            to={`/agents/${agent.id}`}
            className="flex items-center gap-4 rounded-xl border p-4 transition-colors hover:bg-muted/50"
          >
            <AgentAvatar avatar={agent.avatar} className="size-10" />
            <div className="min-w-0 flex-1">
              <p className="truncate font-medium">{agent.name}</p>
              {agent.description && <p className="line-clamp-2 text-sm text-muted-foreground">{agent.description}</p>}
              <p className="truncate text-xs text-muted-foreground">{agent.model}</p>
            </div>
            <AgentStatusBadge status={agent.status} />
          </SpaceLink>
        ))}
      </div>
    </div>
  )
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
