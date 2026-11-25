import {
  type CatalogEntry,
  type CatalogInput,
  type Connector,
  installConnectorMutation,
  listConnectorCatalogOptions,
  problemMessage,
} from '@tuttofare/api'
import { useMutation, useQuery } from '@tanstack/react-query'
import { ArrowLeftIcon, ExternalLinkIcon, SearchIcon } from 'lucide-react'
import { useId, useMemo, useState } from 'react'
import { Field } from '@/components/Field'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Label } from '@/components/ui/label'
import { useSpacePath } from '@/lib/space'

const selectClass = 'h-8 w-full rounded-lg border border-input bg-transparent px-2 text-sm dark:bg-input/30'
const authSummary: Record<CatalogEntry['auth_kind'], string> = {
  none: 'No sign-in',
  headers: 'API key',
  oauth: 'OAuth sign-in',
}

/** Browse the shared connector catalog and install an entry by filling in what it asks for. */
export function ConnectorCatalog({
  installed,
  onInstalled,
  onCancel,
}: {
  /** The space's connectors, to mark entries already added. */
  installed: Connector[]
  onInstalled: (connector: Connector) => void
  onCancel: () => void
}) {
  const catalog = useQuery(listConnectorCatalogOptions())
  const [chosen, setChosen] = useState<CatalogEntry | null>(null)
  const [search, setSearch] = useState('')
  const entries = useMemo(() => {
    const query = search.trim().toLowerCase()
    return (catalog.data ?? []).filter(
      (entry) => !query || `${entry.name} ${entry.description} ${entry.id}`.toLowerCase().includes(query),
    )
  }, [catalog.data, search])

  if (chosen) {
    return (
      <InstallForm
        key={chosen.id}
        entry={chosen}
        taken={installed.map((connector) => connector.slug)}
        onInstalled={onInstalled}
        onBack={() => setChosen(null)}
      />
    )
  }

  return (
    <div className="grid gap-3 rounded-lg border p-3">
      <div className="flex items-center gap-2">
        <div className="relative flex-1">
          <SearchIcon className="pointer-events-none absolute top-1/2 left-2 size-4 -translate-y-1/2 text-muted-foreground" />
          <Input
            aria-label="Search the catalog"
            className="pl-8"
            value={search}
            placeholder="Search connectors"
            autoFocus
            onChange={(event) => setSearch(event.target.value)}
          />
        </div>
        <Button type="button" variant="ghost" size="sm" onClick={onCancel}>
          Close
        </Button>
      </div>
      {catalog.isPending && <p className="text-sm text-muted-foreground">Loading the catalog…</p>}
      {catalog.isError && (
        <p role="alert" className="text-sm text-destructive">
          {problemMessage(catalog.error)}
        </p>
      )}
      {catalog.data?.length === 0 && (
        <p className="text-sm text-muted-foreground">
          The catalog is empty or turned off on this server. Add a connector by hand instead.
        </p>
      )}
      {catalog.data && catalog.data.length > 0 && entries.length === 0 && (
        <p className="text-sm text-muted-foreground">Nothing matches “{search}”.</p>
      )}
      <div className="grid gap-2 sm:grid-cols-2">
        {entries.map((entry) => {
          const added = installed.some((connector) => connector.catalog_id === entry.id)
          return (
            <button
              key={entry.id}
              type="button"
              className="grid gap-1 rounded-lg border p-3 text-left text-sm transition-colors hover:bg-muted/50 focus-visible:ring-2 focus-visible:ring-ring focus-visible:outline-none"
              onClick={() => setChosen(entry)}
            >
              <span className="flex items-center gap-2 font-medium">
                {entry.name}
                {added && (
                  <span className="rounded-full bg-muted px-2 py-0.5 text-xs font-normal text-muted-foreground">
                    Added
                  </span>
                )}
              </span>
              <span className="line-clamp-2 text-muted-foreground">{entry.description}</span>
              <span className="text-xs text-muted-foreground">{authSummary[entry.auth_kind]}</span>
            </button>
          )
        })}
      </div>
    </div>
  )
}

/** A free id for the entry: its own, else `<id>-2`, `<id>-3`, … */
function freeSlug(id: string, taken: string[]): string {
  const used = new Set(taken)
  if (!used.has(id)) return id
  for (let n = 2; ; n++) {
    const candidate = `${id.slice(0, 37)}-${n}`
    if (!used.has(candidate)) return candidate
  }
}

function InstallForm({
  entry,
  taken,
  onInstalled,
  onBack,
}: {
  entry: CatalogEntry
  taken: string[]
  onInstalled: (connector: Connector) => void
  onBack: () => void
}) {
  const spacePath = useSpacePath()
  const [values, setValues] = useState<Record<string, string>>(() =>
    Object.fromEntries(
      entry.inputs.map((input) => [
        input.name,
        // A required choice without a default starts on its first option, as the select shows.
        input.default ?? (input.required ? (input.options[0] ?? '') : ''),
      ]),
    ),
  )
  // Editable fields seeded from the entry; the form is keyed by entry, so a new one remounts it.
  // react-doctor-disable-next-line react-doctor/no-derived-useState
  const [name, setName] = useState(entry.name)
  const [slug, setSlug] = useState(() => freeSlug(entry.id, taken))
  const install = useMutation({ ...installConnectorMutation(), onSuccess: onInstalled })

  return (
    <form
      className="grid gap-4 rounded-lg border p-3"
      onSubmit={(event) => {
        event.preventDefault()
        // Empty values are left out, so the server applies defaults and reports missing ones.
        const inputs = Object.fromEntries(Object.entries(values).filter(([, value]) => value.trim()))
        install.mutate({ ...spacePath, body: { catalog_id: entry.id, inputs, name, slug } })
      }}
    >
      <div className="grid gap-1">
        <Button type="button" variant="link" size="sm" className="h-auto justify-self-start p-0" onClick={onBack}>
          <ArrowLeftIcon /> Catalog
        </Button>
        <p className="font-medium">{entry.name}</p>
        <p className="text-sm text-muted-foreground">{entry.description}</p>
        {entry.homepage && (
          <a
            href={entry.homepage}
            target="_blank"
            rel="noreferrer noopener"
            className="inline-flex items-center gap-1 justify-self-start text-xs text-muted-foreground underline-offset-2 hover:underline"
          >
            Documentation <ExternalLinkIcon className="size-3" />
          </a>
        )}
      </div>

      {entry.inputs.map((input) => (
        <InputField
          key={input.name}
          input={input}
          value={values[input.name] ?? ''}
          onChange={(value) => setValues((current) => ({ ...current, [input.name]: value }))}
        />
      ))}

      <div className="grid gap-4 sm:grid-cols-2">
        <Field label="Name" required value={name} onChange={(event) => setName(event.target.value)} />
        <Field
          label="Id (agents see tools as mcp__id__tool)"
          required
          value={slug}
          pattern="[a-z][a-z0-9\-]*"
          spellCheck={false}
          onChange={(event) => setSlug(event.target.value)}
        />
      </div>

      <div className="grid gap-1 rounded-lg bg-muted/50 p-3 text-xs text-muted-foreground">
        <p>
          Connects to <code className="break-all">{entry.url}</code>
        </p>
        {entry.auth_kind === 'headers' && <p>Sends {entry.header_names.join(', ')}, stored encrypted.</p>}
        {entry.auth_kind === 'oauth' && <p>After adding it, you sign in on the server's own page.</p>}
      </div>

      {install.isError && (
        <p role="alert" className="text-sm text-destructive">
          {problemMessage(install.error)}
        </p>
      )}
      <div className="flex gap-2">
        <Button type="submit" size="sm" disabled={install.isPending}>
          {entry.auth_kind === 'oauth' ? 'Add and sign in' : 'Add connector'}
        </Button>
        <Button type="button" variant="ghost" size="sm" onClick={onBack}>
          Cancel
        </Button>
      </div>
    </form>
  )
}

function InputField({
  input,
  value,
  onChange,
}: {
  input: CatalogInput
  value: string
  onChange: (value: string) => void
}) {
  const id = useId()
  const label = input.required ? input.title : `${input.title} (optional)`
  return (
    <div className="grid gap-2">
      <Label htmlFor={id}>{label}</Label>
      {input.options.length > 0 ? (
        <select
          id={id}
          className={selectClass}
          value={value}
          required={input.required}
          onChange={(event) => onChange(event.target.value)}
        >
          {!input.required && !input.default && <option value="">None</option>}
          {input.options.map((option) => (
            <option key={option} value={option}>
              {option}
            </option>
          ))}
        </select>
      ) : (
        <Input
          id={id}
          type={input.format === 'password' ? 'password' : input.format === 'uri' ? 'url' : 'text'}
          autoComplete="off"
          spellCheck={false}
          value={value}
          required={input.required}
          placeholder={input.placeholder ?? ''}
          minLength={input.min_length ?? undefined}
          maxLength={input.max_length ?? undefined}
          onChange={(event) => onChange(event.target.value)}
        />
      )}
      {input.description && <p className="text-xs text-muted-foreground">{input.description}</p>}
    </div>
  )
}
