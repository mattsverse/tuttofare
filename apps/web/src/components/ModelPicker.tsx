import { listProvidersOptions, type ProviderOption } from '@tuttofare/api'
import { useQuery } from '@tanstack/react-query'
import { useId, useMemo, useState } from 'react'
import {
  Combobox,
  ComboboxCollection,
  ComboboxContent,
  ComboboxEmpty,
  ComboboxGroup,
  ComboboxInput,
  ComboboxItem,
  ComboboxLabel,
  ComboboxList,
} from '@/components/ui/combobox'
import { Label } from '@/components/ui/label'
import { SpaceLink } from '@/components/SpaceLink'
import { useSpacePath } from '@/lib/space'

/** One choice: `value` is what agents store, `provider/model`. */
export interface ModelItem {
  value: string
  label: string
  modelId: string
  providerId: string
  providerName: string
  detail: string
  /** Typed by hand rather than picked from a catalog. */
  custom?: boolean
}

interface ModelGroup {
  value: string
  label: string
  items: ModelItem[]
}

/** More rows than this make the list slow and useless; typing narrows it. */
const LIMIT = 150

/** Formats a context window as 200K or 1M. */
function contextLabel(tokens: number | null | undefined): string {
  if (!tokens) return ''
  return tokens >= 1_000_000 ? `${+(tokens / 1_000_000).toFixed(1)}M context` : `${Math.round(tokens / 1000)}K context`
}

function toGroups(providers: ProviderOption[]): ModelGroup[] {
  return providers.map((provider) => ({
    value: provider.id,
    label: provider.kind === 'custom' ? `${provider.name} (endpoint)` : provider.name,
    items: provider.models.map((model) => ({
      value: `${provider.id}/${model.id}`,
      label: model.name,
      modelId: model.id,
      providerId: provider.id,
      providerName: provider.name,
      detail: [contextLabel(model.context_window), model.reasoning && 'thinking', model.images && 'images']
        .filter(Boolean)
        .join(' · '),
    })),
  }))
}

/** Every word of the query must appear in the provider, the model id or its name. */
export function matchesQuery(item: ModelItem, query: string): boolean {
  if (item.custom) return true
  const haystack = `${item.providerName} ${item.providerId} ${item.modelId} ${item.label}`.toLowerCase()
  return query
    .toLowerCase()
    .split(/\s+/)
    .filter(Boolean)
    .every((word) => haystack.includes(word))
}

/** A typed `provider/model` for a known provider, offered when the catalog does not list it. */
export function customItem(query: string, providers: ProviderOption[]): ModelItem | null {
  const text = query.trim()
  const slash = text.indexOf('/')
  if (slash <= 0 || slash === text.length - 1 || /\s/.test(text)) return null
  const provider = providers.find((p) => p.id === text.slice(0, slash))
  if (!provider) return null
  const modelId = text.slice(slash + 1)
  if (provider.models.some((model) => model.id === modelId)) return null
  return {
    value: text,
    label: `Use ${text}`,
    modelId,
    providerId: provider.id,
    providerName: provider.name,
    detail: 'not in the list',
    custom: true,
  }
}

/**
 * A searchable list of every model of the connected providers, grouped by provider. Submits
 * `provider/model` as the form field `name`.
 */
export function ModelPicker({ name, defaultValue }: { name: string; defaultValue?: string }) {
  const providers = useQuery(listProvidersOptions(useSpacePath()))
  const inputId = useId()
  const [query, setQuery] = useState('')
  const [selected, setSelected] = useState<ModelItem | null>(null)
  const [touched, setTouched] = useState(false)

  const all = useMemo(() => providers.data?.providers ?? [], [providers.data])
  // Keep an agent's current provider listed even if it was disconnected since.
  const currentProviderId = defaultValue?.split('/')[0]
  const usable = useMemo(
    () => all.filter((p) => p.connected || p.id === currentProviderId),
    [all, currentProviderId],
  )
  const groups = useMemo(() => toGroups(usable), [usable])

  // Until the person picks something, show the agent's current model.
  const initial = useMemo(() => {
    if (!defaultValue) return null
    const listed = groups.flatMap((group) => group.items).find((item) => item.value === defaultValue)
    if (listed) return listed
    const [providerId, ...rest] = defaultValue.split('/')
    const provider = usable.find((p) => p.id === providerId)
    return {
      value: defaultValue,
      label: rest.join('/'),
      modelId: rest.join('/'),
      providerId,
      providerName: provider?.name ?? providerId,
      detail: '',
      custom: true,
    }
  }, [defaultValue, groups, usable])
  const value = touched ? selected : initial

  const custom = customItem(query, usable)
  const items = custom ? [{ value: '__custom', label: 'Not in the list', items: [custom] }, ...groups] : groups
  const matches = useMemo(
    () => groups.reduce((count, group) => count + group.items.filter((item) => matchesQuery(item, query)).length, 0),
    [groups, query],
  )

  if (providers.isSuccess && usable.length === 0) {
    return (
      <p className="rounded-lg border p-3 text-sm text-muted-foreground">
        No provider is connected yet.{' '}
        <SpaceLink to="/settings/providers" className="text-foreground underline underline-offset-4">
          Connect one in Providers
        </SpaceLink>{' '}
        (an API key or an OpenAI-compatible endpoint), then come back.
      </p>
    )
  }

  return (
    <div className="grid gap-2">
      <Label htmlFor={inputId}>Model</Label>
      <input type="hidden" name={name} value={value?.value ?? ''} />
      <Combobox<ModelItem>
        items={items}
        value={value}
        onValueChange={(item) => {
          setTouched(true)
          setSelected(item)
        }}
        onInputValueChange={setQuery}
        filter={matchesQuery}
        itemToStringLabel={(item) => `${item.providerName} · ${item.modelId}`}
        itemToStringValue={(item) => item.value}
        isItemEqualToValue={(item, other) => item.value === other.value}
        limit={LIMIT}
        autoHighlight
      >
        <ComboboxInput
          id={inputId}
          placeholder={providers.isPending ? 'Loading models…' : 'Search models, such as sonnet or ollama llama'}
          disabled={!providers.data}
          className="w-full"
        />
        <ComboboxContent>
          <ComboboxEmpty>No model matches. Type provider/model-id to use one that is not listed.</ComboboxEmpty>
          <ComboboxList>
            {(group: ModelGroup) => (
              <ComboboxGroup key={group.value} items={group.items}>
                <ComboboxLabel>{group.label}</ComboboxLabel>
                <ComboboxCollection>
                  {(item: ModelItem) => (
                    <ComboboxItem key={item.value} value={item}>
                      <div className="grid min-w-0 flex-1">
                        <span className="truncate">{item.label}</span>
                        <span className="truncate text-xs text-muted-foreground">
                          {item.custom ? item.detail : [item.modelId !== item.label && item.modelId, item.detail].filter(Boolean).join(' · ')}
                        </span>
                      </div>
                    </ComboboxItem>
                  )}
                </ComboboxCollection>
              </ComboboxGroup>
            )}
          </ComboboxList>
          {matches > LIMIT && (
            <p className="border-t px-3 py-2 text-xs text-muted-foreground">
              Showing {LIMIT} of {matches} models. Keep typing to narrow the list.
            </p>
          )}
        </ComboboxContent>
      </Combobox>
      <p className="text-xs text-muted-foreground">
        {value ? (
          <>
            Runs as <code>{value.value}</code>
          </>
        ) : (
          'Search across all connected providers.'
        )}
      </p>
    </div>
  )
}
