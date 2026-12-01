import {
  type AuthKind,
  type Connector,
  type Exposure,
  checkConnectorMutation,
  createConnectorMutation,
  deleteConnectorMutation,
  listConnectorsOptions,
  problemMessage,
  signOutConnectorMutation,
  startConnectorSignInMutation,
  updateConnectorMutation,
} from '@tuttofare/api'
import { useMutation, useQuery } from '@tanstack/react-query'
import { LibraryIcon, PlusIcon, XIcon } from 'lucide-react'
import { useEffect, useId, useRef, useState } from 'react'
import { useParams, useSearchParams } from 'react-router'
import { toast } from 'sonner'
import { zAuthKind, zExposure } from '@tuttofare/api/zod'
import { ConnectorCatalog } from '@/components/ConnectorCatalog'
import { Field } from '@/components/Field'
import { Button } from '@/components/ui/button'
import { Card, CardContent, CardDescription, CardHeader } from '@/components/ui/card'
import { Input } from '@/components/ui/input'
import { Label } from '@/components/ui/label'
import { queryClient } from '@/lib/query'
import { useIsSpaceOwner, useSpacePath } from '@/lib/space'
import { OwnersOnlyNote } from '@/components/OwnersOnlyNote'
import { cn } from '@/lib/utils'

const selectClass = 'h-8 w-full rounded-lg border border-input bg-transparent px-2 text-sm dark:bg-input/30'
/** Every cached connector list, whatever its space: query keys match partially. */
const refresh = () => queryClient.invalidateQueries({ queryKey: [{ _id: 'listConnectors' }] })
const onError = (error: unknown) => toast.error(problemMessage(error))

const authLabels: Record<AuthKind, string> = { none: 'No authentication', headers: 'Headers', oauth: 'OAuth sign-in' }
const exposureLabels: Record<Exposure, string> = {
  codemode: 'From scripts (recommended)',
  deferred: 'After a search',
  direct: 'Always declared',
}
const exposureHelp: Record<Exposure, string> = {
  codemode: 'The agent finds tools by searching and calls them from short scripts. Suits most servers.',
  deferred: 'Tools are declared once the agent finds them with a search. Suits servers with many tools.',
  direct: 'Every tool is declared to the model up front. Suits a few tools used all the time.',
}

/** Sends the browser to the server's sign-in page; it comes back to this page. */
function useSignIn() {
  return useMutation({
    ...startConnectorSignInMutation(),
    onSuccess: ({ authorization_url }) => window.location.assign(authorization_url),
    onError,
  })
}

export function ConnectorsPage() {
  const connectors = useQuery(listConnectorsOptions(useSpacePath()))
  const owner = useIsSpaceOwner()
  const [editing, setEditing] = useState<Connector | 'new' | 'catalog' | null>(null)
  const [params, setParams] = useSearchParams()
  // Settings shows every section at once; a sign-in returns to /settings/connectors, so only this one answers it.
  const { section } = useParams()
  const signIn = useSignIn()
  const installed = (connector: Connector) => {
    void refresh()
    setEditing(null)
    // A new OAuth connector is only useful once signed in, so go straight there.
    if (connector.auth_kind === 'oauth' && !connector.ready) signIn.mutate({ path: { id: connector.id } })
  }

  // Where an OAuth sign-in ends: `?connected=<id>` or `?error=<message>`.
  useEffect(() => {
    const connected = params.get('connected')
    const error = params.get('error')
    if (section !== 'connectors' || (!connected && !error)) return
    if (connected) toast.success('Signed in. Agents using this connector can use it now.', { id: 'connectors-sign-in' })
    if (error) toast.error(error, { id: 'connectors-sign-in' })
    setParams({}, { replace: true })
    void refresh()
  }, [params, section, setParams])

  return (
    <Card>
      <CardHeader>
        <CardDescription>
          MCP servers the space's agents can use, such as GitHub, Linear or your own tools. Connect one here, then turn
          it on for an agent in its details. One sign-in serves the whole space. Credentials stay in Tuttofare: agents
          reach the server through it and never see a key or token.
        </CardDescription>
      </CardHeader>
      <CardContent className="grid gap-3">
        {!owner && <OwnersOnlyNote />}
        {connectors.data?.length === 0 && editing === null && (
          <p className="text-sm text-muted-foreground">No connectors yet.</p>
        )}
        {connectors.data?.map((connector) =>
          typeof editing === 'object' && editing?.id === connector.id ? (
            <ConnectorForm key={connector.id} connector={connector} onDone={() => setEditing(null)} />
          ) : (
            <ConnectorRow
              key={connector.id}
              connector={connector}
              owner={owner}
              onEdit={() => setEditing(connector)}
            />
          ),
        )}
        {!owner ? null : editing === 'new' ? (
          <ConnectorForm onDone={() => setEditing(null)} />
        ) : editing === 'catalog' ? (
          <ConnectorCatalog
            installed={connectors.data ?? []}
            onInstalled={installed}
            onCancel={() => setEditing(null)}
          />
        ) : (
          <div className="flex flex-wrap gap-2">
            <Button size="sm" onClick={() => setEditing('catalog')}>
              <LibraryIcon /> Browse catalog
            </Button>
            <Button variant="outline" size="sm" onClick={() => setEditing('new')}>
              <PlusIcon /> Add your own
            </Button>
          </div>
        )}
      </CardContent>
    </Card>
  )
}

function ConnectorRow({ connector, owner, onEdit }: { connector: Connector; owner: boolean; onEdit: () => void }) {
  const [tools, setTools] = useState<string[] | null>(null)
  return (
    <div className="grid gap-2 rounded-lg border p-3 text-sm">
      <div className="flex flex-wrap items-center gap-x-3 gap-y-2">
        <div className="min-w-0 flex-1">
          <p className="font-medium">
            {connector.name} <code className="text-xs font-normal text-muted-foreground">{connector.slug}</code>
          </p>
          <p className="truncate text-muted-foreground">
            {connector.url} · {authLabels[connector.auth_kind]}
            {connector.auth_kind === 'headers' && ` (${connector.header_names.join(', ')})`}
          </p>
        </div>
        <Status connector={connector} />
      </div>
      {connector.auth_error && <p className="text-destructive">{connector.auth_error}</p>}
      {tools && (
        <p className="text-muted-foreground">
          {tools.length === 0 ? 'Connected, but the server offers no tools.' : `${tools.length} tools: ${tools.join(', ')}`}
        </p>
      )}
      <ConnectorActions connector={connector} owner={owner} onEdit={onEdit} onTools={setTools} />
    </div>
  )
}

function ConnectorActions({
  connector,
  owner,
  onEdit,
  onTools,
}: {
  connector: Connector
  owner: boolean
  onEdit: () => void
  /** The tool names a check found, or null when it failed. */
  onTools: (tools: string[] | null) => void
}) {
  const path = { path: { id: connector.id } }
  const check = useMutation({
    ...checkConnectorMutation(),
    onSuccess: (result) => {
      onTools(result.tools.map((tool) => tool.name))
      void refresh()
    },
    onError: (error) => {
      onTools(null)
      onError(error)
      void refresh()
    },
  })
  const signIn = useSignIn()
  const signOut = useMutation({ ...signOutConnectorMutation(), onSuccess: () => refresh(), onError })
  const remove = useMutation({ ...deleteConnectorMutation(), onSuccess: () => refresh(), onError })
  const oauth = owner && connector.auth_kind === 'oauth'

  return (
    <div className="flex flex-wrap gap-1">
      {oauth && (
        <Button size="sm" variant={connector.ready ? 'ghost' : 'default'} disabled={signIn.isPending} onClick={() => signIn.mutate(path)}>
          {connector.ready ? 'Sign in again' : 'Sign in'}
        </Button>
      )}
      <Button size="sm" variant="ghost" disabled={!connector.ready || check.isPending} onClick={() => check.mutate(path)}>
        {check.isPending ? 'Checking…' : 'Check connection'}
      </Button>
      {owner && (
        <Button size="sm" variant="ghost" onClick={onEdit}>
          Edit
        </Button>
      )}
      {oauth && connector.ready && (
        <Button
          size="sm"
          variant="ghost"
          onClick={() => {
            if (confirm(`Sign out of ${connector.name}? Agents cannot use it until you sign in again.`)) signOut.mutate(path)
          }}
        >
          Sign out
        </Button>
      )}
      {owner && (
        <Button
          size="sm"
          variant="ghost"
          className="ml-auto text-destructive"
          onClick={() => {
            if (confirm(`Delete ${connector.name}? Agents using it restart without it.`)) remove.mutate(path)
          }}
        >
          Delete
        </Button>
      )}
    </div>
  )
}

function Status({ connector }: { connector: Connector }) {
  const [label, tone] = connector.auth_error
    ? ['Needs attention', 'bg-destructive/10 text-destructive']
    : connector.ready
      ? ['Ready', 'bg-emerald-500/10 text-emerald-700 dark:text-emerald-400']
      : ['Sign in needed', 'bg-amber-500/10 text-amber-700 dark:text-amber-400']
  return <span className={cn('rounded-full px-2 py-0.5 text-xs font-medium', tone)}>{label}</span>
}

/** Lower-case letters, digits and -, starting with a letter, as the server requires. */
function slugify(name: string): string {
  return name
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^[^a-z]+/, '')
    .replace(/-+$/, '')
    .slice(0, 40)
}

interface HeaderRow {
  key: number
  name: string
  value: string
  /** The server has a value for this header; an empty value keeps it. */
  stored: boolean
}

let nextKey = 0
const headerRow = (name = '', stored = false): HeaderRow => ({ key: nextKey++, name, value: '', stored })

function ConnectorForm({ connector, onDone }: { connector?: Connector; onDone: () => void }) {
  const spacePath = useSpacePath()
  const [name, setName] = useState(connector?.name ?? '')
  const [slug, setSlug] = useState(connector?.slug ?? '')
  const [url, setUrl] = useState(connector?.url ?? '')
  const [description, setDescription] = useState(connector?.description ?? '')
  const [exposure, setExposure] = useState<Exposure>(connector?.exposure ?? 'codemode')
  const [authKind, setAuthKind] = useState<AuthKind>(connector?.auth_kind ?? 'oauth')
  const [headers, setHeaders] = useState(() => initialHeaders(connector))
  const [clientId, setClientId] = useState(connector?.oauth_client_id ?? '')
  const [clientSecret, setClientSecret] = useState('')
  const [scope, setScope] = useState(connector?.oauth_scope ?? '')
  const [advanced, setAdvanced] = useState(() => hasCustomOAuth(connector))

  const signIn = useSignIn()
  const done = (saved: Connector) => {
    void refresh()
    onDone()
    // A new OAuth connector is only useful once signed in, so go straight there.
    if (saved.auth_kind === 'oauth' && !saved.ready) signIn.mutate({ path: { id: saved.id } })
  }
  const create = useMutation({ ...createConnectorMutation(), onSuccess: done })
  const update = useMutation({ ...updateConnectorMutation(), onSuccess: done })
  const save = connector ? update : create
  const authChanged = connector !== undefined && connector.auth_kind !== authKind

  return (
    <form
      className="grid gap-4 rounded-lg border p-3"
      onSubmit={(event) => {
        event.preventDefault()
        const auth = authBody(authKind, { headers, keepStored: !authChanged, clientId, clientSecret, scope })
        if (connector) {
          update.mutate({
            path: { id: connector.id },
            body: { name, url, description, exposure, auth_kind: authKind, ...auth },
          })
        } else {
          create.mutate({ ...spacePath, body: { name, slug, url, description, exposure, auth_kind: authKind, ...auth } })
        }
      }}
    >
      <NameFields
        name={name}
        onName={setName}
        slug={slug}
        onSlug={setSlug}
        slugLocked={connector !== undefined}
      />
      <Field
        label="Server URL (streamable HTTP)"
        required
        type="url"
        value={url}
        placeholder="https://mcp.example.com/mcp"
        spellCheck={false}
        onChange={(event) => setUrl(event.target.value)}
      />
      <Field
        label="What it offers (optional, for the agent)"
        value={description}
        maxLength={500}
        placeholder="Issues and pull requests of our repositories"
        onChange={(event) => setDescription(event.target.value)}
      />
      <ExposureField value={exposure} onChange={setExposure} />
      <AuthKindField value={authKind} onChange={setAuthKind} changed={authChanged} />

      {authKind === 'headers' && (
        <HeadersEditor headers={headers} onChange={setHeaders} keepStored={!authChanged} />
      )}

      {authKind === 'oauth' && (
        <OAuthFields
          advanced={advanced}
          onAdvanced={() => setAdvanced(true)}
          clientId={clientId}
          onClientId={setClientId}
          clientSecret={clientSecret}
          onClientSecret={setClientSecret}
          hasStoredSecret={Boolean(connector?.has_oauth_client_secret)}
          scope={scope}
          onScope={setScope}
        />
      )}

      <FormFooter
        error={save.isError ? problemMessage(save.error) : null}
        editing={connector !== undefined}
        authKind={authKind}
        pending={save.isPending || signIn.isPending}
        onCancel={onDone}
      />
    </form>
  )
}

function initialHeaders(connector: Connector | undefined): HeaderRow[] {
  if (connector?.auth_kind === 'headers' && connector.header_names.length > 0) {
    return connector.header_names.map((header) => headerRow(header, true))
  }
  return [headerRow('Authorization')]
}

/** The connector uses its own OAuth client or scopes, so the form opens with those fields shown. */
function hasCustomOAuth(connector: Connector | undefined): boolean {
  return Boolean(connector?.oauth_client_id || connector?.oauth_scope)
}

/** The name, and the id that follows it until edited by hand. A saved connector's id cannot change. */
function NameFields({
  name,
  onName,
  slug,
  onSlug,
  slugLocked,
}: {
  name: string
  onName: (value: string) => void
  slug: string
  onSlug: (value: string) => void
  slugLocked: boolean
}) {
  // Read only while typing the name, so it never needs a render.
  const slugTouched = useRef(slugLocked)
  return (
    <div className="grid gap-4 sm:grid-cols-2">
      <Field
        label="Name"
        required
        value={name}
        placeholder="GitHub"
        onChange={(event) => {
          onName(event.target.value)
          if (!slugTouched.current) onSlug(slugify(event.target.value))
        }}
      />
      <Field
        label="Id (agents see tools as mcp__id__tool)"
        required
        value={slug}
        disabled={slugLocked}
        placeholder="github"
        pattern="[a-z][a-z0-9\-]*"
        spellCheck={false}
        onChange={(event) => {
          slugTouched.current = true
          onSlug(event.target.value)
        }}
      />
    </div>
  )
}

function ExposureField({ value, onChange }: { value: Exposure; onChange: (value: Exposure) => void }) {
  const id = useId()
  return (
    <div className="grid gap-2">
      <Label htmlFor={id}>How the agent reaches its tools</Label>
      <select id={id} className={selectClass} value={value} onChange={(event) => {
          const picked = zExposure.safeParse(event.target.value)
          if (picked.success) onChange(picked.data)
        }}>
        {zExposure.options.map((exposure) => (
          <option key={exposure} value={exposure}>
            {exposureLabels[exposure]}
          </option>
        ))}
      </select>
      <p className="text-xs text-muted-foreground">{exposureHelp[value]}</p>
    </div>
  )
}

function AuthKindField({
  value,
  onChange,
  changed,
}: {
  value: AuthKind
  onChange: (value: AuthKind) => void
  /** The saved connector uses another kind. */
  changed: boolean
}) {
  const id = useId()
  return (
    <div className="grid gap-2">
      <Label htmlFor={id}>Authentication</Label>
      <select id={id} className={selectClass} value={value} onChange={(event) => {
          const picked = zAuthKind.safeParse(event.target.value)
          if (picked.success) onChange(picked.data)
        }}>
        {zAuthKind.options.map((kind) => (
          <option key={kind} value={kind}>
            {authLabels[kind]}
          </option>
        ))}
      </select>
      {changed && <p className="text-xs text-muted-foreground">Saving drops the credentials of the old kind.</p>}
    </div>
  )
}

function FormFooter({
  error,
  editing,
  authKind,
  pending,
  onCancel,
}: {
  error: string | null
  editing: boolean
  authKind: AuthKind
  pending: boolean
  onCancel: () => void
}) {
  let label = 'Add connector'
  if (editing) label = 'Save'
  else if (authKind === 'oauth') label = 'Add and sign in'
  return (
    <>
      {error && (
        <p role="alert" className="text-sm text-destructive">
          {error}
        </p>
      )}
      {editing && (
        <p className="text-xs text-muted-foreground">Running agents that use this connector restart when you save.</p>
      )}
      <div className="flex gap-2">
        <Button type="submit" size="sm" disabled={pending}>
          {label}
        </Button>
        <Button type="button" variant="ghost" size="sm" onClick={onCancel}>
          Cancel
        </Button>
      </div>
    </>
  )
}

/** The credential fields of a save: only the chosen kind's, the others cleared. */
function authBody(
  authKind: AuthKind,
  form: { headers: HeaderRow[]; keepStored: boolean; clientId: string; clientSecret: string; scope: string },
) {
  const oauth = authKind === 'oauth'
  return {
    headers:
      authKind === 'headers'
        ? form.headers
            .filter((header) => header.name.trim())
            .map((header) => ({
              name: header.name.trim(),
              // An untouched stored header keeps its value, unless the auth kind changed.
              value: header.stored && !header.value && form.keepStored ? null : header.value,
            }))
        : null,
    oauth_client_id: oauth ? form.clientId : null,
    oauth_client_secret: oauth && form.clientSecret ? form.clientSecret : null,
    oauth_scope: oauth ? form.scope : null,
  }
}

function OAuthFields({
  advanced,
  onAdvanced,
  clientId,
  onClientId,
  clientSecret,
  onClientSecret,
  hasStoredSecret,
  scope,
  onScope,
}: {
  advanced: boolean
  onAdvanced: () => void
  clientId: string
  onClientId: (value: string) => void
  clientSecret: string
  onClientSecret: (value: string) => void
  hasStoredSecret: boolean
  scope: string
  onScope: (value: string) => void
}) {
  const redirectUrl = `${window.location.origin}/api/v1/connectors/oauth/callback`
  return (
    <div className="grid gap-3">
      <p className="text-xs text-muted-foreground">
        After saving, you sign in on the server's own page. Tuttofare registers itself when the server allows it,
        and keeps the tokens fresh.
      </p>
      {advanced ? (
        <div className="grid gap-3 rounded-lg bg-muted/50 p-3">
          <p className="text-xs text-muted-foreground">
            For servers that do not let Tuttofare register: create an OAuth client there with the redirect URL{' '}
            <code className="break-all">{redirectUrl}</code>
          </p>
          <div className="grid gap-3 sm:grid-cols-2">
            <Field
              label="Client ID (optional)"
              value={clientId}
              spellCheck={false}
              onChange={(event) => onClientId(event.target.value)}
            />
            <Field
              label="Client secret (optional)"
              type="password"
              autoComplete="off"
              value={clientSecret}
              disabled={!clientId.trim()}
              placeholder={hasStoredSecret ? 'Unchanged' : ''}
              onChange={(event) => onClientSecret(event.target.value)}
            />
          </div>
          <Field
            label="Scopes (optional, space-separated)"
            value={scope}
            spellCheck={false}
            placeholder="The server's advertised scopes"
            onChange={(event) => onScope(event.target.value)}
          />
        </div>
      ) : (
        <Button type="button" variant="link" size="sm" className="h-auto justify-self-start p-0" onClick={onAdvanced}>
          Use my own OAuth client or scopes
        </Button>
      )}
    </div>
  )
}

function HeadersEditor({
  headers,
  onChange,
  keepStored,
}: {
  headers: HeaderRow[]
  onChange: (headers: HeaderRow[]) => void
  keepStored: boolean
}) {
  const change = (key: number, patch: Partial<HeaderRow>) =>
    onChange(headers.map((header) => (header.key === key ? { ...header, ...patch } : header)))
  return (
    <div className="grid gap-2">
      <p className="text-sm font-medium">Headers sent with every request</p>
      <p className="text-xs text-muted-foreground">
        Such as <code>Authorization</code> with <code>Bearer &lt;token&gt;</code>, or <code>X-API-Key</code>. Values are
        stored encrypted and cannot be read back.
      </p>
      {headers.map((header) => (
        <div key={header.key} className="grid grid-cols-[minmax(0,2fr)_minmax(0,3fr)_auto] gap-2">
          <Input
            aria-label="Header name"
            value={header.name}
            placeholder="Authorization"
            spellCheck={false}
            required
            onChange={(event) => change(header.key, { name: event.target.value, stored: false })}
          />
          <Input
            aria-label={`Value of ${header.name || 'the header'}`}
            type="password"
            autoComplete="off"
            value={header.value}
            required={!(header.stored && keepStored)}
            placeholder={header.stored && keepStored ? 'Unchanged' : 'Bearer …'}
            onChange={(event) => change(header.key, { value: event.target.value })}
          />
          <Button
            type="button"
            variant="ghost"
            size="icon-sm"
            aria-label={`Remove ${header.name || 'header'}`}
            disabled={headers.length === 1}
            onClick={() => onChange(headers.filter((other) => other.key !== header.key))}
          >
            <XIcon />
          </Button>
        </div>
      ))}
      <Button
        type="button"
        variant="outline"
        size="xs"
        className="justify-self-start"
        onClick={() => onChange([...headers, headerRow()])}
      >
        <PlusIcon /> Add header
      </Button>
    </div>
  )
}
