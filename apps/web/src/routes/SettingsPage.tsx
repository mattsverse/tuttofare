import {
  listComputerProvidersOptions,
  listConnectorsOptions,
  listProvidersOptions,
  listSecretsOptions,
  listSessionsOptions,
  listSkillsOptions,
  listSpaceMembersOptions,
} from '@tuttofare/api'
import { useQuery } from '@tanstack/react-query'
import {
  BookOpenIcon,
  CableIcon,
  KeyRoundIcon,
  type LucideIcon,
  MonitorSmartphoneIcon,
  PlugIcon,
  SearchIcon,
  ServerIcon,
  UserIcon,
  UsersIcon,
  XIcon,
} from 'lucide-react'
import { useEffect, useRef, useState } from 'react'
import { useParams } from 'react-router'
import { useIsSpaceOwner, useSpace, useSpacePath } from '@/lib/space'
import { cn } from '@/lib/utils'
import { PageBody, PageHeader } from '@/routes/AppLayout'
import { ComputersPage } from '@/routes/ComputersPage'
import { ConnectorsPage } from '@/routes/ConnectorsPage'
import { ProfilePage } from '@/routes/ProfilePage'
import { ProvidersPage } from '@/routes/ProvidersPage'
import { SecretsPage } from '@/routes/SecretsPage'
import { SessionsPage } from '@/routes/SessionsPage'
import { SkillsPage } from '@/routes/SkillsPage'
import { SpacePage } from '@/routes/SpacePage'

interface Section {
  /** Also its address: `/settings/<id>` opens the page at it. */
  id: string
  group: 'space' | 'account'
  label: string
  icon: LucideIcon
  blurb: string
  /** Words a search finds it by, beyond its label, blurb and what it lists. */
  keywords: string[]
  Content: () => React.ReactNode
  ownersOnly?: boolean
}

/** What a space shares, then the person's own settings, the same in every space. */
const sections: Section[] = [
  {
    id: 'space',
    group: 'space',
    label: 'Space',
    icon: UsersIcon,
    blurb: 'Its name, its members and the links that let someone join.',
    keywords: ['members', 'invite', 'role', 'owner', 'rename', 'leave', 'delete'],
    Content: SpacePage,
  },
  {
    id: 'providers',
    group: 'space',
    label: 'Model providers',
    icon: PlugIcon,
    blurb: 'The model APIs the space’s agents use.',
    keywords: ['api key', 'models', 'base url', 'proxy', 'gateway', 'openai-compatible', 'endpoint'],
    Content: ProvidersPage,
  },
  {
    id: 'computers',
    group: 'space',
    label: 'Computers',
    icon: ServerIcon,
    blurb: 'Where the agents’ computers run.',
    keywords: ['sandbox', 'default', 'api key', 'sign in'],
    Content: ComputersPage,
  },
  {
    id: 'connectors',
    group: 'space',
    label: 'Connectors',
    icon: CableIcon,
    blurb: 'MCP servers the agents can use, such as GitHub or Linear.',
    keywords: ['mcp', 'tools', 'oauth', 'sign in', 'catalog'],
    Content: ConnectorsPage,
  },
  {
    id: 'skills',
    group: 'space',
    label: 'Skills',
    icon: BookOpenIcon,
    blurb: 'Instructions for kinds of task, written by people or saved by agents.',
    keywords: ['always allowed', 'instructions'],
    Content: SkillsPage,
  },
  {
    id: 'secrets',
    group: 'space',
    label: 'Secrets',
    icon: KeyRoundIcon,
    blurb: 'Environment variables for the agents. Only owners see them.',
    keywords: ['environment', 'env', 'infisical', 'token', 'api key'],
    Content: SecretsPage,
    ownersOnly: true,
  },
  {
    id: 'profile',
    group: 'account',
    label: 'Profile',
    icon: UserIcon,
    blurb: 'Your name, passkeys and linked chat accounts.',
    keywords: ['name', 'email', 'passkey', 'telegram', 'discord', 'slack', 'chat', 'sign out'],
    Content: ProfilePage,
  },
  {
    id: 'sessions',
    group: 'account',
    label: 'Sessions',
    icon: MonitorSmartphoneIcon,
    blurb: 'The browsers you are signed in on.',
    keywords: ['device', 'browser', 'sign out'],
    Content: SessionsPage,
  },
]

/**
 * What each section lists, for search, and what needs a look. The sections run these same queries,
 * so this reads their cache rather than asking again.
 */
function useSectionData(owner: boolean) {
  const path = useSpacePath()
  const members = useQuery(listSpaceMembersOptions(path)).data
  const providers = useQuery(listProvidersOptions(path)).data
  const computers = useQuery(listComputerProvidersOptions(path)).data
  const connectors = useQuery(listConnectorsOptions(path)).data
  const skills = useQuery(listSkillsOptions(path)).data
  const secrets = useQuery({ ...listSecretsOptions(path), enabled: owner }).data
  const sessions = useQuery(listSessionsOptions()).data

  const terms: Record<string, string[]> = {
    space: members?.flatMap((member) => [member.name, member.email]) ?? [],
    providers: providers?.providers.flatMap((provider) => [provider.name, provider.env_var ?? '']) ?? [],
    computers: computers?.map((provider) => provider.name) ?? [],
    connectors: connectors?.flatMap((connector) => [connector.name, connector.slug]) ?? [],
    skills: skills?.map((skill) => skill.name) ?? [],
    secrets: secrets?.secrets.map((secret) => secret.name) ?? [],
    sessions: sessions?.flatMap((session) => session.user_agent ?? []) ?? [],
  }
  const waiting = connectors?.filter((connector) => !connector.ready) ?? []
  const attention: Record<string, string | undefined> = {
    providers:
      providers && !providers.providers.some((provider) => provider.connected)
        ? 'No provider is connected, so agents cannot start.'
        : undefined,
    connectors:
      waiting.length > 0
        ? `${waiting.map((connector) => connector.name).join(', ')} ${waiting.length === 1 ? 'needs' : 'need'} signing in.`
        : undefined,
  }
  return { terms, attention }
}

const matches = (needle: string, texts: string[]) => texts.some((text) => text.toLowerCase().includes(needle))

/**
 * Settings: every section on one page, a contents list that follows the scroll, and a search that
 * narrows the page to what matches. `/settings/<section>` opens it at that section.
 */
export function SettingsPage() {
  const owner = useIsSpaceOwner()
  const spaceName = useSpace()?.name ?? 'Space'
  const [query, setQuery] = useState('')
  const { terms, attention } = useSectionData(owner)
  const visible = sections.filter((section) => owner || !section.ownersOnly)
  const needle = query.trim().toLowerCase()
  const shown = new Set(
    visible
      .filter((section) => !needle || matches(needle, [section.label, section.blurb, ...section.keywords, ...(terms[section.id] ?? [])]))
      .map((section) => section.id),
  )
  const current = useCurrentSection(visible[0]?.id ?? '')
  useOpenSection()
  const groupLabel = (group: Section['group']) => (group === 'space' ? spaceName : 'Account')

  return (
    <>
      <PageHeader>
        <h1 className="text-sm font-medium">Settings</h1>
        <SettingsSearch
          query={query}
          onChange={(next) => {
            setQuery(next)
            document.getElementById('settings-top')?.scrollIntoView({ block: 'start' })
          }}
        />
      </PageHeader>
      <PageBody>
        <div id="settings-top" className="grid scroll-mt-8 grid-cols-[minmax(0,1fr)] gap-10 md:grid-cols-[11rem_minmax(0,1fr)]">
          {/* A row that scrolls sideways on narrow screens, a sticky column beside the sections on wide ones. */}
          <nav aria-label="Settings contents" className="-mx-1 overflow-x-auto md:mx-0 md:overflow-visible">
            <div className="flex gap-1 md:sticky md:top-8 md:grid md:gap-4">
              {(['space', 'account'] as const).map((group) => {
                const items = visible.filter((section) => section.group === group && shown.has(section.id))
                if (items.length === 0) return null
                return (
                  <div key={group} className="contents md:grid md:gap-0.5">
                    <p className="hidden truncate px-2.5 pb-1 text-xs font-medium text-muted-foreground md:block">{groupLabel(group)}</p>
                    {items.map((section) => (
                      <ContentsLink key={section.id} section={section} current={current === section.id} attention={attention[section.id]} />
                    ))}
                  </div>
                )
              })}
            </div>
          </nav>
          <div className="grid min-w-0 grid-cols-[minmax(0,1fr)] gap-14 pb-[40vh]">
            {shown.size === 0 && (
              <p className="text-sm text-muted-foreground">
                No settings match “{query.trim()}”.{' '}
                <button type="button" className="font-medium text-foreground underline underline-offset-4" onClick={() => setQuery('')}>
                  Clear the search
                </button>
              </p>
            )}
            {visible.map((section) => (
              // Hidden rather than unmounted, so a search keeps half-filled forms.
              <section
                key={section.id}
                id={`settings-${section.id}`}
                data-settings-section
                hidden={!shown.has(section.id)}
                aria-labelledby={`settings-${section.id}-title`}
                className="scroll-mt-8"
              >
                <div className="mb-4 border-b pb-3">
                  <h2 id={`settings-${section.id}-title`} className="flex items-center gap-2 text-base font-semibold">
                    <section.icon className="size-4 text-muted-foreground" />
                    {section.label}
                  </h2>
                  <p className="mt-0.5 text-sm text-muted-foreground">{section.blurb}</p>
                  {attention[section.id] && (
                    <p className="mt-2 text-sm font-medium text-amber-700 dark:text-amber-400">{attention[section.id]}</p>
                  )}
                </div>
                <section.Content />
              </section>
            ))}
          </div>
        </div>
      </PageBody>
    </>
  )
}

function ContentsLink({ section, current, attention }: { section: Section; current: boolean; attention?: string }) {
  return (
    <button
      type="button"
      onClick={() => {
        const reduce = matchMedia('(prefers-reduced-motion: reduce)').matches
        document.getElementById(`settings-${section.id}`)?.scrollIntoView({ behavior: reduce ? 'auto' : 'smooth', block: 'start' })
      }}
      className={cn(
        'relative flex shrink-0 items-center gap-2 rounded-lg px-2.5 py-1.5 text-left text-sm text-muted-foreground transition-colors duration-150 ease-out hover:bg-muted hover:text-foreground',
        current && 'font-medium text-foreground max-md:bg-muted',
      )}
    >
      <span
        aria-hidden
        className={cn(
          'absolute inset-y-2 left-0 hidden w-0.5 rounded-full bg-foreground opacity-0 transition-opacity duration-150 ease-out md:block',
          current && 'opacity-100',
        )}
      />
      <span className="truncate">{section.label}</span>
      {attention && <span className="size-1.5 shrink-0 rounded-full bg-amber-500" title={attention} />}
    </button>
  )
}

/** The search box in the page's top bar. `/` focuses it; Escape clears it. */
function SettingsSearch({ query, onChange }: { query: string; onChange: (query: string) => void }) {
  const input = useRef<HTMLInputElement>(null)
  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      const target = event.target
      const typing =
        target instanceof HTMLInputElement ||
        target instanceof HTMLTextAreaElement ||
        target instanceof HTMLSelectElement ||
        (target instanceof HTMLElement && target.isContentEditable)
      if (event.key === '/' && !typing && !event.metaKey && !event.ctrlKey && !event.altKey) {
        event.preventDefault()
        input.current?.focus()
      }
    }
    addEventListener('keydown', onKey)
    return () => removeEventListener('keydown', onKey)
  }, [])

  return (
    <label className="ml-auto flex h-8 w-full max-w-64 items-center gap-2 rounded-lg border border-input bg-transparent px-2 text-sm focus-within:border-ring focus-within:ring-3 focus-within:ring-ring/50 dark:bg-input/30">
      <SearchIcon className="size-4 shrink-0 text-muted-foreground" />
      <input
        ref={input}
        type="search"
        value={query}
        onChange={(event) => onChange(event.target.value)}
        onKeyDown={(event) => {
          if (event.key === 'Escape') {
            onChange('')
            event.currentTarget.blur()
          }
        }}
        placeholder="Search settings"
        aria-label="Search settings"
        className="min-w-0 flex-1 bg-transparent outline-none placeholder:text-muted-foreground [&::-webkit-search-cancel-button]:hidden"
      />
      {query ? (
        <button type="button" aria-label="Clear the search" onClick={() => onChange('')} className="text-muted-foreground hover:text-foreground">
          <XIcon className="size-3.5" />
        </button>
      ) : (
        <kbd className="rounded border px-1 font-sans text-[10px] text-muted-foreground">/</kbd>
      )}
    </label>
  )
}

/** The section crossing the top third of the page, for the contents list to mark. */
function useCurrentSection(first: string) {
  const [current, setCurrent] = useState(first)
  useEffect(() => {
    // Callbacks report only what changed, so keep every section in the band; the first one wins.
    const shown = [...document.querySelectorAll('[data-settings-section]')]
    const inBand = new Set<Element>()
    const observer = new IntersectionObserver(
      (entries) => {
        for (const entry of entries) {
          if (entry.isIntersecting) inBand.add(entry.target)
          else inBand.delete(entry.target)
        }
        const top = shown.find((el) => inBand.has(el))
        if (top) setCurrent(top.id.replace('settings-', ''))
      },
      { rootMargin: '-56px 0px -66% 0px' }, // below the page's 56px top bar
    )
    for (const el of shown) observer.observe(el)
    return () => observer.disconnect()
  }, [])
  return current
}

/**
 * Opens the page at `/settings/<section>`. The sections above it load after it
 * is shown and push it down, so it is followed until it settles or the person scrolls themselves.
 */
function useOpenSection() {
  const { section } = useParams()
  useEffect(() => {
    const el = section ? document.getElementById(`settings-${section}`) : null
    if (!el?.parentElement) return undefined
    const follow = () => el.scrollIntoView({ block: 'start' })
    follow()
    const resizes = new ResizeObserver(follow)
    resizes.observe(el.parentElement)
    const stop = () => resizes.disconnect()
    const timer = setTimeout(stop, 2000)
    const inputs = ['wheel', 'touchstart', 'keydown', 'pointerdown'] as const
    for (const type of inputs) addEventListener(type, stop, { passive: true })
    return () => {
      resizes.disconnect()
      clearTimeout(timer)
      for (const type of inputs) removeEventListener(type, stop)
    }
  }, [section])
}
