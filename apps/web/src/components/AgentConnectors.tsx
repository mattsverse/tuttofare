import {
  getAgentConnectorsOptions,
  getAgentConnectorsQueryKey,
  listConnectorsOptions,
  problemMessage,
  setAgentConnectorsMutation,
} from '@tuttofare/api'
import { useMutation, useQuery } from '@tanstack/react-query'
import { toast } from 'sonner'
import { queryClient } from '@/lib/query'
import { SpaceLink } from '@/components/SpaceLink'
import { useSpacePath } from '@/lib/space'

/** Which of the person's connectors (MCP servers) this agent uses. */
export function AgentConnectors({ agentId, running }: { agentId: string; running: boolean }) {
  const path = { path: { id: agentId } }
  const connectors = useQuery(listConnectorsOptions(useSpacePath()))
  const chosen = useQuery(getAgentConnectorsOptions(path))
  const set = useMutation({
    ...setAgentConnectorsMutation(),
    onSuccess: (result) => queryClient.setQueryData(getAgentConnectorsQueryKey(path), result),
    onError: (error) => toast.error(problemMessage(error)),
  })
  const ids = set.isPending ? (set.variables.body.connector_ids ?? []) : (chosen.data?.connector_ids ?? [])
  const checked = new Set(ids)

  return (
    <div className="grid gap-3">
      <h3 className="text-sm font-medium text-muted-foreground">Connectors</h3>
      {connectors.data?.length === 0 && (
        <p className="text-xs text-muted-foreground">
          Give the agent tools from MCP servers, such as GitHub or Linear. Add them in{' '}
          <SpaceLink to="/settings/connectors" className="underline underline-offset-2">
            Connectors
          </SpaceLink>
          .
        </p>
      )}
      {connectors.data && connectors.data.length > 0 && chosen.data && (
        <>
          <ul className="grid gap-1">
            {connectors.data.map((connector) => (
              <li key={connector.id}>
                <label className="flex items-start gap-2 rounded-md px-1 py-1 text-sm hover:bg-muted/50">
                  <input
                    type="checkbox"
                    className="mt-1"
                    checked={checked.has(connector.id)}
                    disabled={set.isPending}
                    onChange={(event) => {
                      const next = event.target.checked
                        ? [...ids, connector.id]
                        : ids.filter((id) => id !== connector.id)
                      set.mutate({ ...path, body: { connector_ids: next } })
                    }}
                  />
                  <span className="min-w-0">
                    <span className="block truncate">{connector.name}</span>
                    {!connector.ready && (
                      <span className="block text-xs text-amber-700 dark:text-amber-400">
                        Sign in from Connectors before the agent can use it
                      </span>
                    )}
                    {connector.ready && connector.auth_error && (
                      <span className="block text-xs text-destructive">{connector.auth_error}</span>
                    )}
                  </span>
                </label>
              </li>
            ))}
          </ul>
          {running && <p className="text-xs text-muted-foreground">Changing these restarts the agent.</p>}
        </>
      )}
    </div>
  )
}
