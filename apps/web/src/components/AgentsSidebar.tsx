import { type Agent, listAgentsOptions, listSpacesOptions, listSubagentsOptions, type Space, type User } from '@tuttofare/api'
import { useQueries, useQuery } from '@tanstack/react-query'
import {
  ChevronRightIcon,
  ChevronsUpDownIcon,
  CheckIcon,
  CircleAlertIcon,
  CircleSlashIcon,
  LogOutIcon,
  MessageCircleQuestionIcon,
  PlusIcon,
  ServerIcon,
  SettingsIcon,
  TriangleAlertIcon,
  UserIcon,
  UsersIcon,
} from 'lucide-react'
import { useEffect, useState } from 'react'
import { Link, useMatch, useNavigate } from 'react-router'
import {
  Sidebar,
  SidebarContent,
  SidebarFooter,
  SidebarGroup,
  SidebarGroupContent,
  SidebarGroupLabel,
  SidebarHeader,
  SidebarMenu,
  SidebarMenuAction,
  SidebarMenuButton,
  SidebarMenuItem,
  SidebarMenuSkeleton,
  SidebarMenuSub,
  SidebarMenuSubButton,
  SidebarMenuSubItem,
  SidebarRail,
} from '@/components/ui/sidebar'
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from '@/components/ui/collapsible'
import { AgentAvatar } from '@/components/AgentAvatar'
import { UserAvatar } from '@/components/UserAvatar'
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from '@/components/ui/dropdown-menu'
import { Spinner } from '@/components/ui/spinner'
import { type Activity, agentActivity, markSeen, useSeen } from '@/lib/agent-activity'
import { liveSubagents, type SidebarState, sidebarState, sidebarStates, subagentAsks } from '@/lib/sidebar'
import { useCurrentUser } from '@/lib/session'
import { type SubagentPhase, subagentPhase } from '@/lib/subagents'
import { useSpace, useSpaceLink, useSpacePath } from '@/lib/space'
import { useSignOut } from '@/routes/ProfilePage'
import { cn } from '@/lib/utils'

export function AgentsSidebar() {
  const agents = useQuery(listAgentsOptions(useSpacePath()))
  const seen = useSeen()
  const user = useCurrentUser()

  // An agent this browser has never shown starts out seen, so only later work counts as new.
  useEffect(() => {
    for (const agent of agents.data ?? []) {
      if (seen[agent.id] === undefined) markSeen(agent.id, agent.status.settled_at ?? 0)
    }
  }, [agents.data, seen])

  return (
    <Sidebar>
      <SidebarHeader>
        <SidebarMenu>
          <SidebarMenuItem>
            <SpaceMenu />
          </SidebarMenuItem>
          <SidebarMenuItem>
            <NewAgentButton />
          </SidebarMenuItem>
        </SidebarMenu>
      </SidebarHeader>
      <SidebarContent className="gap-0">
        {agents.data && agents.data.length > 0 ? (
          <AgentSections agents={agents.data} seen={seen} />
        ) : (
          <SidebarGroup>
            <SidebarGroupLabel>Agents</SidebarGroupLabel>
            <SidebarGroupContent>
              <SidebarMenu>
                {agents.isPending &&
                  Array.from({ length: 3 }, (_, index) => (
                    <SidebarMenuItem key={index}>
                      <SidebarMenuSkeleton />
                    </SidebarMenuItem>
                  ))}
                {agents.data && <p className="px-2 py-1 text-xs text-muted-foreground">No agents yet.</p>}
              </SidebarMenu>
            </SidebarGroupContent>
          </SidebarGroup>
        )}
      </SidebarContent>
      <SidebarFooter>
        <SidebarMenu>
          <SidebarMenuItem>{user && <AccountMenu user={user} />}</SidebarMenuItem>
        </SidebarMenu>
      </SidebarFooter>
      <SidebarRail />
    </Sidebar>
  )
}

function NewAgentButton() {
  const link = useSpaceLink()
  return (
    <SidebarMenuButton render={<Link to={link('?new')} />}>
      <PlusIcon />
      New agent
    </SidebarMenuButton>
  )
}

const sectionLabels: Record<SidebarState, string> = { needs: 'Needs you', working: 'Working', idle: 'Idle', stopped: 'Stopped' }

/**
 * The agents in sections by state: what needs you, what's working, what's idle, and what's stopped
 * (folded until opened, or while it holds the open agent).
 */
function AgentSections({ agents, seen }: { agents: Agent[]; seen: Record<string, number> }) {
  const open = useMatch('/s/:spaceId/agents/:id')?.params.id
  // Each agent's sub-agents: the status stream keeps these lists current.
  const lists = useQueries({ queries: agents.map((agent) => listSubagentsOptions({ path: { id: agent.id } })) })
  const childrenOf = new Map(agents.map((agent, index) => [agent.id, lists[index]?.data ?? []]))
  // The person's own choices; unset sections and agents follow the defaults below.
  const [folded, setFolded] = useState<Partial<Record<SidebarState, boolean>>>({})
  const [expanded, setExpanded] = useState<Record<string, boolean>>({})
  const [now] = useState(Date.now)

  const rows = agents.map((agent) => {
    const children = childrenOf.get(agent.id) ?? []
    // The open agent's work is being watched as it happens.
    const activity = agentActivity(agent.status, agent.id === open ? Infinity : seen[agent.id])
    const showChildren = expanded[agent.id] ?? (liveSubagents(children, now) || children.some((child) => child.id === open))
    return { agent, children, activity, state: sidebarState(agent, activity, children), showChildren }
  })
  const sections = sidebarStates
    .map((state) => ({ state, rows: rows.filter((row) => row.state === state) }))
    .filter((section) => section.rows.length > 0)

  return sections.map(({ state, rows: sectionRows }) => {
    const holdsOpen = sectionRows.some((row) => row.agent.id === open || row.children.some((child) => child.id === open))
    const isOpen = folded[state] === undefined ? state !== 'stopped' || holdsOpen : !folded[state]
    return (
      <Collapsible key={state} open={isOpen} onOpenChange={(next) => setFolded((f) => ({ ...f, [state]: !next }))}>
        <SidebarGroup className="py-1">
          <SidebarGroupLabel
            render={<CollapsibleTrigger />}
            className={cn('w-full cursor-pointer gap-1 hover:text-sidebar-foreground', state === 'needs' && 'text-amber-600 dark:text-amber-400')}
          >
            <ChevronRightIcon className={cn('size-3.5! transition-transform duration-200 ease-out motion-reduce:transition-none', isOpen && 'rotate-90')} />
            {sectionLabels[state]}
            <span className="ml-auto font-normal tabular-nums opacity-70">{sectionRows.length}</span>
          </SidebarGroupLabel>
          <CollapsibleContent className="h-(--collapsible-panel-height) overflow-hidden transition-[height] duration-200 ease-[cubic-bezier(0.23,1,0.32,1)] data-ending-style:h-0 data-starting-style:h-0 motion-reduce:transition-none">
            <SidebarGroupContent>
              <SidebarMenu>
                {sectionRows.map((row) => (
                  <AgentItem
                    key={row.agent.id}
                    agent={row.agent}
                    activity={row.activity}
                    subagents={row.children}
                    open={open}
                    showSubagents={row.showChildren}
                    onToggleSubagents={() => setExpanded((e) => ({ ...e, [row.agent.id]: !row.showChildren }))}
                  />
                ))}
              </SidebarMenu>
            </SidebarGroupContent>
          </CollapsibleContent>
        </SidebarGroup>
      </Collapsible>
    )
  })
}

/** The current space, switching to the person's other spaces and making new ones. */
function SpaceMenu() {
  const navigate = useNavigate()
  const current = useSpace()
  const spaces = useQuery(listSpacesOptions())
  const link = useSpaceLink()
  return (
    <DropdownMenu>
      <DropdownMenuTrigger render={<SidebarMenuButton size="lg" title="Switch space" />}>
        <SpaceBadge space={current} />
        <span className="grid min-w-0 flex-1 text-left leading-tight">
          <span className="truncate font-semibold">{current?.name ?? 'Tuttofare'}</span>
          <span className="truncate text-xs text-muted-foreground">
            {current && `${current.member_count} ${current.member_count === 1 ? 'member' : 'members'}`}
          </span>
        </span>
        <ChevronsUpDownIcon className="text-muted-foreground" />
      </DropdownMenuTrigger>
      <DropdownMenuContent side="bottom" align="start" className="min-w-56">
        {spaces.data?.map((space) => (
          <DropdownMenuItem key={space.id} onClick={() => navigate(`/s/${space.id}`)}>
            <SpaceBadge space={space} small />
            <span className="flex-1 truncate">{space.name}</span>
            {space.id === current?.id && <CheckIcon />}
          </DropdownMenuItem>
        ))}
        <DropdownMenuSeparator />
        <DropdownMenuItem onClick={() => navigate(link('/settings/space'))}>
          <UsersIcon /> Members and invites
        </DropdownMenuItem>
        <DropdownMenuItem onClick={() => navigate('/new-space')}>
          <PlusIcon /> New space
        </DropdownMenuItem>
      </DropdownMenuContent>
    </DropdownMenu>
  )
}

/** A space's initial on a square, like an organization's logo. */
function SpaceBadge({ space, small = false }: { space: Space | undefined; small?: boolean }) {
  return (
    <span
      aria-hidden
      className={cn(
        'flex shrink-0 items-center justify-center rounded-md bg-primary font-semibold text-primary-foreground',
        small ? 'size-5 text-[0.65rem]' : 'size-7 text-xs',
      )}
    >
      {space?.name.trim().charAt(0).toUpperCase() ?? '·'}
    </span>
  )
}

/** The signed-in person: their avatar and name, opening Settings and Sign out. */
function AccountMenu({ user }: { user: User }) {
  const navigate = useNavigate()
  const logout = useSignOut()
  const link = useSpaceLink()
  const inSettings = useMatch('/s/:spaceId/settings/*') !== null
  return (
    <DropdownMenu>
      <DropdownMenuTrigger
        render={<SidebarMenuButton size="lg" isActive={inSettings} title={user.email} />}
      >
        <UserAvatar user={user} className="size-7" />
        <span className="grid min-w-0 flex-1 text-left leading-tight">
          <span className="truncate font-medium">{user.name}</span>
          <span className="truncate text-xs text-muted-foreground">{user.email}</span>
        </span>
        <ChevronsUpDownIcon className="text-muted-foreground" />
      </DropdownMenuTrigger>
      <DropdownMenuContent side="top" align="start">
        <DropdownMenuItem onClick={() => navigate(link('/settings/profile'))}>
          <UserIcon /> Profile
        </DropdownMenuItem>
        <DropdownMenuItem onClick={() => navigate(link('/settings/computers'))}>
          <ServerIcon /> Computers
        </DropdownMenuItem>
        <DropdownMenuItem onClick={() => navigate(link('/settings'))}>
          <SettingsIcon /> All settings
        </DropdownMenuItem>
        <DropdownMenuSeparator />
        <DropdownMenuItem onClick={() => logout.mutate({})}>
          <LogOutIcon /> Sign out
        </DropdownMenuItem>
      </DropdownMenuContent>
    </DropdownMenu>
  )
}

/**
 * An agent, and its sub-agents folded beneath it. The chevron toggles them; folded, a count beside
 * the name stands in for them, amber when one asks for you.
 */
function AgentItem({
  agent,
  activity,
  subagents,
  open,
  showSubagents,
  onToggleSubagents,
}: {
  agent: Agent
  activity: Activity
  subagents: Agent[]
  /** The id of the agent on screen, if any. */
  open: string | undefined
  showSubagents: boolean
  onToggleSubagents: () => void
}) {
  const stopped = agent.status.state === 'stopped'
  const link = useSpaceLink()
  const asking = subagents.some(subagentAsks)
  return (
    <SidebarMenuItem>
      <SidebarMenuButton isActive={agent.id === open} render={<Link to={link(`/agents/${agent.id}`)} />} title={agent.description || undefined}>
        <AgentAvatar avatar={agent.avatar} className={cn('size-5', stopped && 'opacity-60 grayscale')} />
        <span className={cn('min-w-0 flex-1 truncate', stopped && 'text-muted-foreground')}>{agent.name}</span>
        {subagents.length > 0 && !showSubagents && (
          <span className={cn('shrink-0 text-xs tabular-nums', asking ? 'font-medium text-amber-600 dark:text-amber-400' : 'text-muted-foreground')}>
            +{subagents.length}
          </span>
        )}
        <ActivityIndicator activity={activity} className="ml-0" />
      </SidebarMenuButton>
      {subagents.length > 0 && (
        <>
          <SidebarMenuAction onClick={onToggleSubagents} aria-expanded={showSubagents} title={showSubagents ? 'Hide sub-agents' : 'Show sub-agents'}>
            <ChevronRightIcon className={cn('transition-transform duration-200 ease-out motion-reduce:transition-none', showSubagents && 'rotate-90')} />
            <span className="sr-only">
              {showSubagents ? 'Hide' : 'Show'} {agent.name}’s sub-agents
            </span>
          </SidebarMenuAction>
          <SubagentItems subagents={subagents} open={open} shown={showSubagents} />
        </>
      )}
    </SidebarMenuItem>
  )
}

/** Each sub-agent's task with where it is. The list's height animates as it folds; folded, it's inert. */
function SubagentItems({ subagents, open, shown }: { subagents: Agent[]; open: string | undefined; shown: boolean }) {
  const link = useSpaceLink()
  return (
    <div
      className={cn(
        'grid transition-[grid-template-rows] duration-200 ease-[cubic-bezier(0.23,1,0.32,1)] motion-reduce:transition-none',
        shown ? 'grid-rows-[1fr]' : 'grid-rows-[0fr]',
      )}
      inert={!shown}
    >
      <div className="min-h-0 overflow-hidden">
        <SidebarMenuSub className="mr-0 pr-0">
          {subagents.map((child) => {
            const done = !subagentAsks(child) && subagentPhase(child) === 'done'
            return (
              <SidebarMenuSubItem key={child.id}>
                <SidebarMenuSubButton isActive={child.id === open} render={<Link to={link(`/agents/${child.id}`)} />} title={child.subtask?.task}>
                  <SubagentIcon agent={child} />
                  <span className={cn('truncate', done && 'text-muted-foreground')}>{child.subtask?.task ?? child.name}</span>
                </SidebarMenuSubButton>
              </SidebarMenuSubItem>
            )
          })}
        </SidebarMenuSub>
      </div>
    </div>
  )
}

const subagentLabels: Record<SubagentPhase, string> = {
  working: 'Working',
  starting: 'Starting',
  done: 'Done',
  failed: 'Failed',
  stopped: 'Stopped',
}

function SubagentIcon({ agent }: { agent: Agent }) {
  const phase = subagentPhase(agent)
  const label = subagentAsks(agent) ? 'Needs your input' : subagentLabels[phase]
  return (
    <span role="img" aria-label={label} title={label} className="flex size-4 shrink-0 items-center justify-center">
      {subagentAsks(agent) ? (
        <MessageCircleQuestionIcon className="size-3.5 text-amber-500" />
      ) : phase === 'working' || phase === 'starting' ? (
        <Spinner className="size-3.5 text-muted-foreground" aria-hidden />
      ) : phase === 'done' ? (
        <CheckIcon className="size-3.5 text-emerald-600 dark:text-emerald-400" />
      ) : phase === 'failed' ? (
        <TriangleAlertIcon className="size-3.5 text-destructive" />
      ) : (
        <CircleSlashIcon className="size-3.5 text-muted-foreground" />
      )}
    </span>
  )
}

const activityLabels: Record<Activity, string> = {
  'needs-input': 'Needs your input',
  working: 'Working',
  done: 'Finished',
  failed: 'Failed, retrying',
  idle: '',
}

export function ActivityIndicator({ activity, className }: { activity: Activity; className?: string }) {
  if (activity === 'idle') return null
  const label = activityLabels[activity]
  return (
    <span title={label} className={cn('ml-auto flex size-4 shrink-0 items-center justify-center', className)}>
      {activity === 'working' && <Spinner className="size-3.5 text-muted-foreground" aria-label={label} />}
      {activity === 'needs-input' && (
        <MessageCircleQuestionIcon className="size-4 text-amber-500" aria-label={label} role="img" />
      )}
      {activity === 'done' && <span className="size-2 rounded-full bg-emerald-500" role="img" aria-label={label} />}
      {activity === 'failed' && <CircleAlertIcon className="size-4 text-destructive" aria-label={label} role="img" />}
    </span>
  )
}
