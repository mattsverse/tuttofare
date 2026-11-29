import type { ProviderOption } from '@tuttofare/api'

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

export interface ModelGroup {
  value: string
  label: string
  items: ModelItem[]
}

/** Formats a context window as 200K or 1M. */
function contextLabel(tokens: number | null | undefined): string {
  if (!tokens) return ''
  return tokens >= 1_000_000 ? `${+(tokens / 1_000_000).toFixed(1)}M context` : `${Math.round(tokens / 1000)}K context`
}

export function toGroups(providers: ProviderOption[]): ModelGroup[] {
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
