import {
  type ComputerProviderInfo,
  connectComputerProviderMutation,
  disconnectComputerProviderMutation,
  listComputerProvidersOptions,
  listComputerProvidersQueryKey,
  problemMessage,
  setDefaultComputerProviderMutation,
  startComputerProviderSignInMutation,
} from '@tuttofare/api'
import { useMutation, useQuery } from '@tanstack/react-query'
import { useEffect, useState } from 'react'
import { useParams, useSearchParams } from 'react-router'
import { toast } from 'sonner'
import { BoatLogo } from '@/components/BoatLogo'
import { Field } from '@/components/Field'
import { Button } from '@/components/ui/button'
import { Card, CardContent, CardDescription, CardHeader } from '@/components/ui/card'
import { formText } from '@/lib/form'
import { queryClient } from '@/lib/query'
import { useIsSpaceOwner, useSpaceId, useSpacePath } from '@/lib/space'
import { OwnersOnlyNote } from '@/components/OwnersOnlyNote'
import { cn } from '@/lib/utils'

const onError = (error: unknown) => toast.error(problemMessage(error))
const storer = (spaceId: string) => (providers: ComputerProviderInfo[]) =>
  queryClient.setQueryData(listComputerProvidersQueryKey({ path: { space_id: spaceId } }), providers)

/** What each provider is, for the person choosing. */
const about: Record<string, string> = {
  docker: 'Containers on this server, using its Docker engine. Nothing to set up beyond Docker itself.',
  boat: "Ubuntu virtual machines with a desktop on the space's boat.dev account, billed to it. Connect the account to use it.",
}

const isConnected = (provider: ComputerProviderInfo) =>
  provider.connection === 'api_key' || provider.connection === 'signed_in'

/** Starts signing in to a provider: the browser leaves for it and comes back to this page. */
function useSignIn() {
  return useMutation({
    ...startComputerProviderSignInMutation(),
    onSuccess: ({ authorization_url }) => window.location.assign(authorization_url),
    onError,
  })
}

/** Where agents' computers run: pick the default provider and connect accounts. */
export function ComputersPage() {
  const spacePath = useSpacePath()
  const providers = useQuery(listComputerProvidersOptions(spacePath))
  const owner = useIsSpaceOwner()
  const [params, setParams] = useSearchParams()
  // Settings shows every section at once; a sign-in returns to /settings/computers, so only this one answers it.
  const { section } = useParams()

  // Where a sign-in ends: `?connected=<kind>` or `?error=<message>`.
  useEffect(() => {
    const connected = params.get('connected')
    const error = params.get('error')
    if (section !== 'computers' || (!connected && !error)) return
    if (connected) toast.success('Signed in. New computers can run on this account now.', { id: 'computers-sign-in' })
    if (error) toast.error(error, { id: 'computers-sign-in' })
    setParams({}, { replace: true })
    void queryClient.invalidateQueries({ queryKey: listComputerProvidersQueryKey(spacePath) })
  }, [params, section, setParams, spacePath])

  return (
    <Card>
      <CardHeader>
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
  const [enteringKey, setEnteringKey] = useState(false)
  const missing = provider.connection === 'missing'

  return (
    <div className="grid gap-3 rounded-lg border p-3 text-sm">
      <div className="flex flex-wrap items-start gap-3">
        <ProviderSummary provider={provider} />
        {owner && !missing && (
          <ProviderActions provider={provider} enteringKey={enteringKey} onEnterKey={() => setEnteringKey(true)} />
        )}
      </div>
      {owner && missing && <ConnectPanel provider={provider} />}
      {owner && !missing && enteringKey && (
        <KeyForm provider={provider} onCancel={() => setEnteringKey(false)} onDone={() => setEnteringKey(false)} />
      )}
    </div>
  )
}

/** Ways to connect a provider's account: signing in when the server offers it, or an API key. */
function ConnectPanel({ provider }: { provider: ComputerProviderInfo }) {
  const spaceId = useSpaceId()
  const signIn = useSignIn()
  if (!provider.sign_in) return <KeyForm provider={provider} />

  return (
    <div className="grid gap-3">
      <Button
        className="w-full sm:w-fit"
        disabled={signIn.isPending}
        onClick={() => signIn.mutate({ path: { space_id: spaceId, kind: provider.kind } })}
      >
        <ProviderLogo provider={provider} />
        {signIn.isPending ? 'Opening…' : `Sign in with ${provider.name}`}
      </Button>
      <p className="-mt-1 text-xs text-muted-foreground">
        Sign a {provider.name} account in from one space only: signing it in elsewhere can end this connection.
        Other spaces can use an API key of the same account.
      </p>
      <div className="flex items-center gap-3 text-xs text-muted-foreground">
        <span aria-hidden className="h-px flex-1 bg-border" />
        or use an API key
        <span aria-hidden className="h-px flex-1 bg-border" />
      </div>
      <KeyForm provider={provider} />
    </div>
  )
}

function ProviderLogo({ provider }: { provider: ComputerProviderInfo }) {
  return provider.kind === 'boat' ? <BoatLogo /> : null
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
      {/* A missing account only says "connect it", which the actions beside it already offer. */}
      {provider.detail && provider.connection !== 'missing' && (
        <p className={cn('text-xs break-words', provider.available ? 'text-muted-foreground' : 'text-destructive')}>
          {provider.available && isConnected(provider) ? connectedAs(provider) : provider.detail}
        </p>
      )}
    </div>
  )
}

function connectedAs(provider: ComputerProviderInfo) {
  const how = provider.connection === 'signed_in' ? 'signed in' : 'API key'
  return provider.detail ? `Connected as ${provider.detail} (${how})` : `Connected (${how})`
}

function ProviderActions({
  provider,
  enteringKey,
  onEnterKey,
}: {
  provider: ComputerProviderInfo
  enteringKey: boolean
  onEnterKey: () => void
}) {
  const spaceId = useSpaceId()
  const store = storer(spaceId)
  const path = { path: { space_id: spaceId, kind: provider.kind } }
  const makeDefault = useMutation({ ...setDefaultComputerProviderMutation(), onSuccess: store, onError })
  const disconnect = useMutation({ ...disconnectComputerProviderMutation(), onSuccess: store, onError })
  const signIn = useSignIn()
  const connected = isConnected(provider)
  const signInLabel = provider.connection === 'signed_in' ? 'Sign in again' : 'Sign in instead'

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
      {connected && provider.sign_in && !enteringKey && (
        <Button
          variant="ghost"
          size="xs"
          disabled={signIn.isPending}
          onClick={() => {
            // A sign-in only deletes boxes it made itself, not those the key made.
            const switching = provider.connection === 'api_key'
            if (
              !switching ||
              confirm(
                `Switch to signing in? Computers already made with the API key can't be deleted through the sign-in: delete them first, or switch back to the key to delete them later.`,
              )
            ) {
              signIn.mutate(path)
            }
          }}
        >
          <ProviderLogo provider={provider} />
          {signIn.isPending ? 'Opening…' : signInLabel}
        </Button>
      )}
      {connected && !enteringKey && (
        <Button variant="ghost" size="xs" onClick={onEnterKey}>
          {provider.connection === 'api_key' ? 'Replace key' : 'Use an API key'}
        </Button>
      )}
      {connected && !enteringKey && (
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
  onDone?: () => void
}) {
  const spaceId = useSpaceId()
  const connect = useMutation({
    ...connectComputerProviderMutation(),
    onSuccess: (providers) => {
      storer(spaceId)(providers)
      toast.success(`Connected ${provider.name}`)
      onDone?.()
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
        {provider.connection === 'signed_in' && ' It replaces the sign-in.'}
      </p>
      {connect.isError && (
        <p role="alert" className="text-sm text-destructive">
          {problemMessage(connect.error)}
        </p>
      )}
    </form>
  )
}
