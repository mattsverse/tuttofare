import {
  type CustomProvider,
  type ProviderOption,
  type SecretSourceKind,
  createCustomProvider,
  deleteCustomProviderMutation,
  deleteSecretMutation,
  listCustomProvidersOptions,
  listProvidersOptions,
  probeModelsMutation,
  problemMessage,
  putSecret,
  updateBuiltinProvider,
  updateCustomProvider,
} from '@tuttofare/api'
import { useMutation, useQuery } from '@tanstack/react-query'
import { useId, useRef, useState } from 'react'
import { toast } from 'sonner'
import { Field } from '@/components/Field'
import { Button } from '@/components/ui/button'
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from '@/components/ui/card'
import { Label } from '@/components/ui/label'
import { Textarea } from '@/components/ui/textarea'
import { formText } from '@/lib/form'
import { queryClient } from '@/lib/query'
import { useIsSpaceOwner, useSpacePath } from '@/lib/space'
import { OwnersOnlyNote } from '@/routes/SettingsLayout'

const selectClass = 'h-8 w-full rounded-lg border border-input bg-transparent px-2 text-sm dark:bg-input/30'

/** Every cached list these pages change, whatever its space: query keys match partially. */
const refresh = () =>
  Promise.all(
    ['listProviders', 'listCustomProviders', 'listSecrets'].map((id) =>
      queryClient.invalidateQueries({ queryKey: [{ _id: id }] }),
    ),
  )

export function ProvidersPage() {
  const providers = useQuery(listProvidersOptions(useSpacePath()))
  // Where keys live decides what the endpoint form offers, so it waits for the answer.
  const source = providers.data?.secret_source
  return (
    <div className="grid gap-6">
      {!useIsSpaceOwner() && <OwnersOnlyNote />}
      {providers.isError && (
        <p role="alert" className="text-sm text-destructive">
          {problemMessage(providers.error)}
        </p>
      )}
      <BuiltinProviders />
      {source && <CustomProviders source={source} />}
    </div>
  )
}

/** One pi provider of a group: the `provider` in `provider/model`. */
interface GroupMember {
  id: string
  name: string
  baseUrl: string | null
}

interface ProviderGroup {
  envVar: string
  name: string
  connected: boolean
  models: number
  members: GroupMember[]
}

/** pi's API-key providers, one group per key: one key can serve several pi providers. */
function groupBuiltins(providers: ProviderOption[]): ProviderGroup[] {
  const groups = new Map<string, ProviderGroup>()
  for (const provider of providers) {
    if (provider.kind !== 'builtin' || !provider.env_var) continue
    const member = { id: provider.id, name: provider.name, baseUrl: provider.base_url ?? null }
    const group = groups.get(provider.env_var)
    if (group) {
      group.models += provider.models.length
      group.members.push(member)
    } else {
      groups.set(provider.env_var, {
        envVar: provider.env_var,
        name: provider.group,
        connected: provider.connected,
        models: provider.models.length,
        members: [member],
      })
    }
  }
  return [...groups.values()]
}

function BuiltinProviders() {
  const providers = useQuery(listProvidersOptions(useSpacePath()))
  const external = providers.data?.secret_source === 'infisical'
  const all = groupBuiltins(providers.data?.providers ?? [])
  const connected = all.filter((group) => group.connected)
  const available = all.filter((group) => !group.connected).toSorted((a, b) => a.name.localeCompare(b.name))

  return (
    <Card>
      <CardHeader>
        <CardTitle>Providers</CardTitle>
        <CardDescription>
          {external
            ? 'A provider is connected when the space’s Infisical project has its key, under the variable shown. Add or change keys in Infisical; running agents pick up a new key when they restart.'
            : 'Connect a provider with its API key to use its models in the space’s agents. Keys are stored encrypted as the space’s secrets, and running agents pick up a new key when they restart.'}{' '}
          A base URL sends a provider’s requests to a proxy or gateway that speaks its API, keeping its models and
          capabilities.
        </CardDescription>
      </CardHeader>
      <CardContent className="grid gap-3">
        {providers.data?.secret_source_error && (
          <p className="text-sm text-destructive">{providers.data.secret_source_error}</p>
        )}
        {providers.data?.catalog_error && (
          <p className="text-sm text-destructive">
            Could not load the model list from pi, so models are not suggested: {providers.data.catalog_error}
          </p>
        )}
        {connected.map((group) => (
          <ConnectedProvider key={group.envVar} group={group} external={external} />
        ))}
        {providers.isSuccess && connected.length === 0 && (
          <p className="text-sm text-muted-foreground">No provider connected yet.</p>
        )}
        {available.length > 0 && <MoreProviders groups={available} external={external} />}
      </CardContent>
    </Card>
  )
}

function ConnectedProvider({ group, external }: { group: ProviderGroup; external: boolean }) {
  const path = useSpacePath()
  const owner = useIsSpaceOwner()
  const [editing, setEditing] = useState(false)
  const overrides = group.members.filter((member) => member.baseUrl)
  const disconnect = useMutation({
    ...deleteSecretMutation(),
    onSuccess: () => refresh(),
    onError: (error) => toast.error(problemMessage(error)),
  })
  return (
    <div className="flex flex-wrap items-center gap-3 rounded-lg border p-3 text-sm">
      <div className="min-w-0 flex-1">
        <p className="font-medium">{group.name}</p>
        <p className="text-muted-foreground">
          <code>{group.envVar}</code> · {group.models} models
        </p>
        {overrides.map((member) => (
          <p key={member.id} className="truncate text-muted-foreground">
            {group.members.length > 1 ? `${member.id} via ` : 'Via '}
            <code>{member.baseUrl}</code>
          </p>
        ))}
      </div>
      {owner && !editing && (
        <Button variant="ghost" size="sm" onClick={() => setEditing(true)}>
          Base URL
        </Button>
      )}
      {owner && !external && (
        <Button
          variant="outline"
          size="sm"
          onClick={() => {
            if (confirm(`Disconnect ${group.name}? Agents using it will fail until it is connected again${overrides.length > 0 ? ', and its base URL is cleared' : ''}.`)) {
              disconnect.mutate({ path: { ...path.path, name: group.envVar } })
            }
          }}
        >
          Disconnect
        </Button>
      )}
      {editing && <BaseUrlForm group={group} onDone={() => setEditing(false)} />}
    </div>
  )
}

/** A field per pi provider of the group: empty sends its requests to its own API. */
function BaseUrlForm({ group, onDone }: { group: ProviderGroup; onDone: () => void }) {
  const path = useSpacePath()
  const save = useMutation({
    mutationFn: (urls: [string, string][]) =>
      Promise.all(
        urls.map(([provider, url]) =>
          updateBuiltinProvider({ path: { ...path.path, provider }, body: { base_url: url || null }, throwOnError: true }),
        ),
      ),
    onSuccess: () => {
      toast.success(`Saved ${group.name}`)
      onDone()
    },
    onSettled: () => refresh(),
  })
  return (
    <form
      className="grid w-full gap-3 border-t pt-3"
      onSubmit={(event) => {
        event.preventDefault()
        const data = new FormData(event.currentTarget)
        save.mutate(group.members.map((member) => [member.id, formText(data, member.id).trim()]))
      }}
    >
      {group.members.map((member) => (
        <Field
          key={member.id}
          label={group.members.length > 1 ? `Base URL for ${member.id}` : 'Base URL'}
          name={member.id}
          type="url"
          defaultValue={member.baseUrl ?? ''}
          placeholder="Empty for the provider’s own API"
          spellCheck={false}
        />
      ))}
      {save.isError && (
        <p role="alert" className="text-sm text-destructive">
          {problemMessage(save.error)}
        </p>
      )}
      <p className="text-xs text-muted-foreground">
        A proxy or gateway that speaks the provider’s own API, such as https://gateway.example.com. Running agents
        that use it restart when you save.
      </p>
      <div className="flex gap-2">
        <Button type="submit" size="sm" disabled={save.isPending}>
          Save
        </Button>
        <Button type="button" variant="ghost" size="sm" onClick={onDone}>
          Cancel
        </Button>
      </div>
    </form>
  )
}

/** Providers not connected yet: a form for keys kept here, the variables to add to Infisical otherwise. */
function MoreProviders({ groups, external }: { groups: ProviderGroup[]; external: boolean }) {
  const owner = useIsSpaceOwner()
  if (!external) return owner ? <ConnectForm groups={groups} /> : null
  return (
    <p className="text-sm text-muted-foreground">
      Also available:{' '}
      {groups.map((group, index) => (
        <span key={group.envVar}>
          {index > 0 && ', '}
          {group.name} (<code>{group.envVar}</code>)
        </span>
      ))}
      .
    </p>
  )
}

function ConnectForm({ groups }: { groups: ProviderGroup[] }) {
  const path = useSpacePath()
  // Unset until picked, and a pick that is no longer offered falls back to the first group.
  const [envVar, setEnvVar] = useState<string>()
  const selectId = useId()
  const selected = groups.find((group) => group.envVar === envVar) ?? groups[0]
  // A group with several pi providers sets each one's URL once connected.
  const single = selected.members.length === 1 ? selected.members[0] : undefined
  const connect = useMutation({
    mutationFn: async ({ key, baseUrl }: { key: string; baseUrl: string }) => {
      // The URL first: a refused one leaves the provider unconnected rather than half set up.
      if (single && baseUrl) {
        await updateBuiltinProvider({
          path: { ...path.path, provider: single.id },
          body: { base_url: baseUrl },
          throwOnError: true,
        })
      }
      await putSecret({ path: { ...path.path, name: selected.envVar }, body: { value: key }, throwOnError: true })
    },
    onSuccess: () => {
      toast.success(`Connected ${selected.name}`)
    },
    onSettled: () => refresh(),
  })

  return (
    <form
      className="grid gap-3 rounded-lg border p-3 sm:grid-cols-[minmax(0,2fr)_minmax(0,3fr)_auto] sm:items-end"
      onSubmit={(event) => {
        event.preventDefault()
        const form = event.currentTarget
        const data = new FormData(form)
        connect.mutate(
          { key: formText(data, 'key'), baseUrl: formText(data, 'base_url').trim() },
          { onSuccess: () => form.reset() },
        )
      }}
    >
      <div className="grid gap-2">
        <Label htmlFor={selectId}>Connect a provider</Label>
        <select id={selectId} className={selectClass} value={selected.envVar} onChange={(e) => setEnvVar(e.target.value)}>
          {groups.map((group) => (
            <option key={group.envVar} value={group.envVar}>
              {group.name}
            </option>
          ))}
        </select>
      </div>
      <Field
        label={`API key (${selected.envVar})`}
        name="key"
        type="password"
        required
        autoComplete="off"
        placeholder="Paste the key"
      />
      <Button type="submit" disabled={connect.isPending}>
        Connect
      </Button>
      {single && (
        <div className="sm:col-span-3">
          <Field
            label="Base URL (optional)"
            name="base_url"
            type="url"
            placeholder="Empty for the provider’s own API, or a proxy that speaks it"
            spellCheck={false}
          />
        </div>
      )}
      {connect.isError && (
        <p role="alert" className="text-sm text-destructive sm:col-span-3">
          {problemMessage(connect.error)}
        </p>
      )}
    </form>
  )
}

function CustomProviders({ source }: { source: SecretSourceKind }) {
  const endpoints = useQuery(listCustomProvidersOptions(useSpacePath()))
  const owner = useIsSpaceOwner()
  const [editing, setEditing] = useState<CustomProvider | 'new' | null>(null)
  const remove = useMutation({
    ...deleteCustomProviderMutation(),
    onSuccess: () => refresh(),
    onError: (error) => toast.error(problemMessage(error)),
  })

  return (
    <Card>
      <CardHeader>
        <CardTitle>OpenAI-compatible endpoints</CardTitle>
        <CardDescription>
          Any server that speaks the OpenAI chat completions API: Ollama, LM Studio, vLLM, llama.cpp, LiteLLM or a
          hosted gateway. Agents pick its models as <code>id/model</code>.
        </CardDescription>
      </CardHeader>
      <CardContent className="grid gap-3">
        {endpoints.data?.map((endpoint) =>
          editing !== 'new' && editing?.id === endpoint.id ? (
            <EndpointForm key={endpoint.id} endpoint={endpoint} source={source} onDone={() => setEditing(null)} />
          ) : (
            <div key={endpoint.id} className="flex flex-wrap items-center gap-3 rounded-lg border p-3 text-sm">
              <div className="min-w-0 flex-1">
                <p className="font-medium">
                  {endpoint.name} <code className="text-xs font-normal text-muted-foreground">{endpoint.slug}</code>
                </p>
                <p className="truncate text-muted-foreground">
                  {endpoint.base_url} · {endpoint.models.length} models
                  {endpoint.api_key_secret && (
                    <>
                      {' '}
                      · key in <code>{endpoint.api_key_secret}</code>
                    </>
                  )}
                </p>
              </div>
              {owner && (
                <>
                  <Button variant="ghost" size="sm" onClick={() => setEditing(endpoint)}>
                    Edit
                  </Button>
                  <Button
                    variant="ghost"
                    size="sm"
                    className="text-destructive"
                    onClick={() => {
                      if (confirm(`Delete ${endpoint.name}?`)) remove.mutate({ path: { id: endpoint.id } })
                    }}
                  >
                    Delete
                  </Button>
                </>
              )}
            </div>
          ),
        )}
        {!owner ? null : editing === 'new' ? (
          <EndpointForm source={source} onDone={() => setEditing(null)} />
        ) : (
          <Button variant="outline" size="sm" className="justify-self-start" onClick={() => setEditing('new')}>
            Add endpoint
          </Button>
        )}
      </CardContent>
    </Card>
  )
}

/** The secret a new endpoint's key goes in: `lm-studio` → `LM_STUDIO_API_KEY`. */
function keySecretFor(slug: string): string {
  return slug ? `${slug.toUpperCase().replaceAll('-', '_')}_API_KEY` : ''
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

function EndpointForm({
  endpoint,
  source,
  onDone,
}: {
  endpoint?: CustomProvider
  source: SecretSourceKind
  onDone: () => void
}) {
  const spacePath = useSpacePath()
  const local = source === 'local'
  const [name, setName] = useState(endpoint?.name ?? '')
  const [slug, setSlug] = useState(endpoint?.slug ?? '')
  // Read only while typing the name, so it never needs a render.
  const slugTouched = useRef(Boolean(endpoint))
  const [baseUrl, setBaseUrl] = useState(endpoint?.base_url ?? '')
  // Empty: the endpoint takes no key. A new local endpoint suggests one named after its id.
  const [keySecret, setKeySecret] = useState(endpoint?.api_key_secret ?? '')
  const [apiKey, setApiKey] = useState('')
  const [models, setModels] = useState(() => (endpoint?.models ?? []).join('\n'))
  const modelsId = useId()
  // An endpoint without a key secret yet gets a suggested name for a key typed in. Clearing the
  // name of one that has a key removes it (the field is required while a key is typed).
  const secretName = keySecret.trim() || (local && apiKey && !endpoint?.api_key_secret ? keySecretFor(slug) : '')

  const probe = useMutation({
    ...probeModelsMutation(),
    onSuccess: (result) => {
      setModels(result.models.join('\n'))
      toast.success(`Found ${result.models.length} models`)
    },
  })
  const save = useSaveEndpoint(endpoint, onDone)

  return (
    <form
      className="grid gap-4 rounded-lg border p-3"
      onSubmit={(event) => {
        event.preventDefault()
        save.mutate({
          fields: { name, slug, baseUrl, models: models.split('\n').map((model) => model.trim()).filter(Boolean) },
          secretName,
          apiKey: local ? apiKey : '',
        })
      }}
    >
      <div className="grid gap-4 sm:grid-cols-2">
        <Field
          label="Name"
          required
          value={name}
          placeholder="Ollama on the desk"
          onChange={(event) => {
            setName(event.target.value)
            if (!slugTouched.current) setSlug(slugify(event.target.value))
          }}
        />
        <Field
          label="Id (used as id/model, cannot change)"
          required
          value={slug}
          disabled={Boolean(endpoint)}
          placeholder="ollama"
          pattern="[a-z][a-z0-9\-]*"
          spellCheck={false}
          onChange={(event) => {
            slugTouched.current = true
            setSlug(event.target.value)
          }}
        />
      </div>
      <Field
        label="Base URL"
        required
        value={baseUrl}
        placeholder="http://localhost:11434/v1"
        spellCheck={false}
        onChange={(event) => setBaseUrl(event.target.value)}
      />
      <KeyFields
        local={local}
        slug={slug}
        keySecret={keySecret}
        apiKey={apiKey}
        hasKey={Boolean(endpoint?.api_key_secret)}
        onKeySecret={setKeySecret}
        onApiKey={setApiKey}
      />
      <div className="grid gap-2">
        <div className="flex items-center justify-between gap-2">
          <Label htmlFor={modelsId}>Models, one per line</Label>
          <Button
            type="button"
            variant="outline"
            size="xs"
            disabled={!baseUrl || probe.isPending}
            onClick={() =>
              probe.mutate({
                ...spacePath,
                body: {
                  base_url: baseUrl,
                  api_key: apiKey || null,
                  api_key_secret: !apiKey && keySecret.trim() ? keySecret.trim() : null,
                  custom_provider_id: null,
                },
              })
            }
          >
            {probe.isPending ? 'Asking…' : 'Fetch models'}
          </Button>
        </div>
        <Textarea
          id={modelsId}
          rows={4}
          value={models}
          spellCheck={false}
          placeholder={'qwen3:32b\nllama4'}
          onChange={(event) => setModels(event.target.value)}
        />
        {probe.isError && <p className="text-sm text-destructive">{problemMessage(probe.error)}</p>}
      </div>
      {save.isError && (
        <p role="alert" className="text-sm text-destructive">
          {problemMessage(save.error)}
        </p>
      )}
      {endpoint && (
        <p className="text-xs text-muted-foreground">Running agents that use this endpoint restart when you save.</p>
      )}
      <div className="flex gap-2">
        <Button type="submit" size="sm" disabled={save.isPending}>
          {endpoint ? 'Save' : 'Add endpoint'}
        </Button>
        <Button type="button" variant="ghost" size="sm" onClick={onDone}>
          Cancel
        </Button>
      </div>
    </form>
  )
}

interface EndpointFields {
  name: string
  slug: string
  baseUrl: string
  models: string[]
}

/**
 * Saves an endpoint and stores a key typed in as the space's secret `secretName`. A new endpoint is
 * saved first, so a refused one (such as a built-in id) never overwrites a secret. An existing one
 * gets its key first, because saving it restarts the agents that use it.
 */
function useSaveEndpoint(endpoint: CustomProvider | undefined, onDone: () => void) {
  const spacePath = useSpacePath()
  const storeKey = async (secretName: string, apiKey: string) => {
    if (apiKey && secretName) {
      await putSecret({ path: { ...spacePath.path, name: secretName }, body: { value: apiKey }, throwOnError: true })
    }
  }
  return useMutation({
    mutationFn: async ({ fields, secretName, apiKey }: { fields: EndpointFields; secretName: string; apiKey: string }) => {
      const body = { name: fields.name, base_url: fields.baseUrl, models: fields.models }
      if (endpoint) {
        await storeKey(secretName, apiKey)
        await updateCustomProvider({
          path: { id: endpoint.id },
          body: { ...body, api_key_secret: secretName },
          throwOnError: true,
        })
      } else {
        await createCustomProvider({
          ...spacePath,
          body: { ...body, slug: fields.slug, api_key_secret: secretName || null },
          throwOnError: true,
        })
        // The endpoint exists now, so this form cannot add it again: say so and let it close.
        try {
          await storeKey(secretName, apiKey)
        } catch (error) {
          toast.error(`Added ${fields.name}, but its key was not saved: ${problemMessage(error)} Edit it to try again.`)
        }
      }
    },
    onSuccess: onDone,
    // Half of a save may have happened: show what the server has either way.
    onSettled: () => refresh(),
  })
}

/** Which secret holds an endpoint's key and, when the space keeps its secrets here, the key itself. */
function KeyFields({
  local,
  slug,
  keySecret,
  apiKey,
  hasKey,
  onKeySecret,
  onApiKey,
}: {
  local: boolean
  slug: string
  keySecret: string
  apiKey: string
  hasKey: boolean
  onKeySecret: (value: string) => void
  onApiKey: (value: string) => void
}) {
  return (
    <div className="grid gap-2">
      <div className="grid gap-4 sm:grid-cols-2">
        <Field
          label={local ? 'Secret for the key' : 'Infisical secret for the key'}
          value={keySecret}
          pattern="[A-Z_][A-Z0-9_]*"
          title="Upper-case letters, digits and _"
          placeholder={local ? keySecretFor(slug) || 'OLLAMA_API_KEY' : 'Empty for servers without keys'}
          required={local && Boolean(apiKey) && hasKey}
          spellCheck={false}
          autoCapitalize="characters"
          onChange={(event) => onKeySecret(event.target.value)}
        />
        {local && (
          <Field
            label="API key (optional)"
            type="password"
            value={apiKey}
            autoComplete="off"
            placeholder={hasKey ? 'Unchanged' : 'Leave empty for servers without keys'}
            onChange={(event) => onApiKey(event.target.value)}
          />
        )}
      </div>
      <p className="text-xs text-muted-foreground">
        {local
          ? 'The key is kept as one of the space’s secrets, so every agent of the space receives it. Clear the secret name to stop sending a key.'
          : 'Add the key to the space’s Infisical project under this name. Leave it empty for servers without keys.'}
      </p>
    </div>
  )
}
