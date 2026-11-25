import { type Agent, listAgentsOptions, listSpacesOptions, type Space, type User } from '@tuttofare/api'
import { useQuery } from '@tanstack/react-query'
import {
  ChevronsUpDownIcon,
  CheckIcon,
  CircleAlertIcon,
  LogOutIcon,
  MessageCircleQuestionIcon,
  PlusIcon,
  ServerIcon,
  SettingsIcon,
  UserIcon,
  UsersIcon,
} from 'lucide-react'
import { useEffect } from 'react'
import { Link, useMatch, useNavigate } from 'react-router'
import {
  Sidebar,
  SidebarContent,
  SidebarFooter,
  SidebarGroup,
  SidebarGroupAction,
  SidebarGroupContent,
  SidebarGroupLabel,
  SidebarHeader,
  SidebarMenu,
  SidebarMenuButton,
  SidebarMenuItem,
  SidebarMenuSkeleton,
  SidebarRail,
} from '@/components/ui/sidebar'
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
import { useCurrentUser } from '@/lib/session'
import { useSpace, useSpaceLink, useSpacePath } from '@/lib/space'
import { useSignOut } from '@/routes/ProfilePage'
import { cn } from '@/lib/utils'


export function AgentsSidebar() {
  const agents = useQuery(listAgentsOptions(useSpacePath()))
  const seen = useSeen()
  const open = useMatch('/s/:spaceId/agents/:id')?.params.id
  const user = useCurrentUser()
  const link = useSpaceLink()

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
        </SidebarMenu>
      </SidebarHeader>
      <SidebarContent>
        <SidebarGroup>
          <SidebarGroupLabel>Agents</SidebarGroupLabel>
          <SidebarGroupAction render={<Link to={link('?new')} />} title="New agent">
            <PlusIcon />
            <span className="sr-only">New agent</span>
          </SidebarGroupAction>
          <SidebarGroupContent>
            <SidebarMenu>
              {agents.isPending &&
                Array.from({ length: 3 }, (_, index) => (
                  <SidebarMenuItem key={index}>
                    <SidebarMenuSkeleton />
                  </SidebarMenuItem>
                ))}
              {agents.data?.length === 0 && (
                <p className="px-2 py-1 text-xs text-muted-foreground">No agents yet.</p>
              )}
              {agents.data?.map((agent) => (
                <AgentItem
                  key={agent.id}
                  agent={agent}
                  active={agent.id === open}
                  // The open agent's work is being watched as it happens.
                  activity={agentActivity(agent.status, agent.id === open ? Infinity : seen[agent.id])}
                />
              ))}
            </SidebarMenu>
          </SidebarGroupContent>
        </SidebarGroup>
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

function AgentItem({ agent, active, activity }: { agent: Agent; active: boolean; activity: Activity }) {
  const stopped = agent.status.state === 'stopped'
  const link = useSpaceLink()
  return (
    <SidebarMenuItem>
      <SidebarMenuButton isActive={active} render={<Link to={link(`/agents/${agent.id}`)} />} title={agent.description || undefined}>
        <AgentAvatar avatar={agent.avatar} className={cn('size-5', stopped && 'opacity-60 grayscale')} />
        <span className={cn('flex-1 truncate', stopped && 'text-muted-foreground')}>{agent.name}</span>
        <ActivityIndicator activity={activity} />
      </SidebarMenuButton>
    </SidebarMenuItem>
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
