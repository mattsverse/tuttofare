import {
  type ComputerProviderInfo,
  connectComputerProviderMutation,
  disconnectComputerProviderMutation,
  listComputerProvidersOptions,
  listComputerProvidersQueryKey,
  problemMessage,
  setDefaultComputerProviderMutation,
} from '@tuttofare/api'
import { useMutation, useQuery } from '@tanstack/react-query'
import { useState } from 'react'
import { toast } from 'sonner'
import { Field } from '@/components/Field'
import { Button } from '@/components/ui/button'
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from '@/components/ui/card'
import { formText } from '@/lib/form'
import { queryClient } from '@/lib/query'
import { useIsSpaceOwner, useSpaceId, useSpacePath } from '@/lib/space'
import { OwnersOnlyNote } from '@/routes/SettingsLayout'
import { cn } from '@/lib/utils'

const onError = (error: unknown) => toast.error(problemMessage(error))
const storer = (spaceId: string) => (providers: ComputerProviderInfo[]) =>
  queryClient.setQueryData(listComputerProvidersQueryKey({ path: { space_id: spaceId } }), providers)

/** What each provider is, for the person choosing. */
const about: Record<string, string> = {
  docker: 'Containers on this server, using its Docker engine. Nothing to set up beyond Docker itself.',
  boat: "Ubuntu virtual machines with a desktop on the space's boat.dev account, billed to it. Connect a boat API key to use it.",
}

/** Where agents' computers run: pick the default provider and connect accounts. */
export function ComputersPage() {
  const providers = useQuery(listComputerProvidersOptions(useSpacePath()))
  const owner = useIsSpaceOwner()

  return (
    <Card>
      <CardHeader>
        <CardTitle>Computers</CardTitle>
        <CardDescription>
          Where the space's agents' computers run. New computers use the default provider; a computer stays on the
          provider it was made on.
        </CardDescription>
      </CardHeader>
      <CardContent className="grid gap-3">
        {!owner && <OwnersOnlyNote />}
        {providers.data?.map((provider) => <ProviderRow key={provider.kind} provider={provider} owner={owner} />)}
      </CardContent>
    </Card>
  )
}

function ProviderRow({ provider, owner }: { provider: ComputerProviderInfo; owner: boolean }) {
  const [replacing, setReplacing] = useState(false)
  const showKeyForm = owner && (provider.key === 'missing' || replacing)

  return (
    <div className="grid gap-3 rounded-lg border p-3 text-sm">
      <div className="flex flex-wrap items-start gap-3">
        <ProviderSummary provider={provider} />
        {owner && <ProviderActions provider={provider} replacing={replacing} onReplace={() => setReplacing(true)} />}
      </div>
      {showKeyForm && (
        <KeyForm
          provider={provider}
          onCancel={replacing ? () => setReplacing(false) : undefined}
          onDone={() => setReplacing(false)}
        />
      )}
    </div>
  )
}

function ProviderSummary({ provider }: { provider: ComputerProviderInfo }) {
  return (
    <div className="min-w-0 flex-1">
      <p className="flex items-center gap-2 font-medium">
        <span
          aria-hidden
          className={cn('size-2 rounded-full', provider.available ? 'bg-emerald-500' : 'bg-muted-foreground/40')}
        />
        {provider.name}
        {provider.default && (
          <span className="rounded-md bg-muted px-1.5 py-0.5 text-xs font-normal text-muted-foreground">Default</span>
        )}
      </p>
      <p className="text-muted-foreground">{about[provider.kind]}</p>
      {provider.detail && (
        <p className={cn('text-xs break-words', provider.available ? 'text-muted-foreground' : 'text-destructive')}>
          {provider.available && provider.key === 'connected' ? `Connected as ${provider.detail}` : provider.detail}
        </p>
      )}
    </div>
  )
}

function ProviderActions({
  provider,
  replacing,
  onReplace,
}: {
  provider: ComputerProviderInfo
  replacing: boolean
  onReplace: () => void
}) {
  const spaceId = useSpaceId()
  const store = storer(spaceId)
  const path = { path: { space_id: spaceId, kind: provider.kind } }
  const makeDefault = useMutation({ ...setDefaultComputerProviderMutation(), onSuccess: store, onError })
  const disconnect = useMutation({ ...disconnectComputerProviderMutation(), onSuccess: store, onError })

  return (
    <div className="flex flex-wrap gap-1">
      {!provider.default && (
        <Button
          variant="outline"
          size="xs"
          disabled={!provider.available || makeDefault.isPending}
          onClick={() => makeDefault.mutate({ path: { space_id: spaceId }, body: { provider: provider.kind } })}
        >
          Make default
        </Button>
      )}
      {provider.key === 'connected' && !replacing && (
        <>
          <Button variant="ghost" size="xs" onClick={onReplace}>
            Replace key
          </Button>
          <Button
            variant="ghost"
            size="xs"
            className="text-destructive"
            disabled={disconnect.isPending}
            onClick={() => {
              if (confirm(`Disconnect ${provider.name}? Computers on it stop working until you connect it again.`)) {
                disconnect.mutate(path)
              }
            }}
          >
            Disconnect
          </Button>
        </>
      )}
    </div>
  )
}

function KeyForm({
  provider,
  onCancel,
  onDone,
}: {
  provider: ComputerProviderInfo
  onCancel?: () => void
  onDone: () => void
}) {
  const spaceId = useSpaceId()
  const connect = useMutation({
    ...connectComputerProviderMutation(),
    onSuccess: (providers) => {
      storer(spaceId)(providers)
      toast.success(`Connected ${provider.name}`)
      onDone()
    },
  })

  return (
    <form
      className="grid gap-2"
      onSubmit={(event) => {
        event.preventDefault()
        const key = formText(new FormData(event.currentTarget), 'key')
        connect.mutate({ path: { space_id: spaceId, kind: provider.kind }, body: { key } })
      }}
    >
      <div className="flex items-end gap-2">
        <div className="flex-1">
          <Field
            label={`${provider.name} API key`}
            name="key"
            type="password"
            required
            autoComplete="off"
            placeholder="Paste the key"
          />
        </div>
        <Button type="submit" size="sm" disabled={connect.isPending}>
          {connect.isPending ? 'Checking…' : 'Connect'}
        </Button>
        {onCancel && (
          <Button type="button" variant="ghost" size="sm" onClick={onCancel}>
            Cancel
          </Button>
        )}
      </div>
      <p className="text-xs text-muted-foreground">
        Checked with {provider.name}, stored encrypted, and only used by Tuttofare: agents never see it.
      </p>
      {connect.isError && (
        <p role="alert" className="text-sm text-destructive">
          {problemMessage(connect.error)}
        </p>
      )}
    </form>
  )
}
