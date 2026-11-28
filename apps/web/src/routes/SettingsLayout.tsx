import {
  BookOpenIcon,
  CableIcon,
  KeyRoundIcon,
  MonitorSmartphoneIcon,
  PlugIcon,
  ServerIcon,
  UserIcon,
  UsersIcon,
} from 'lucide-react'
import { NavLink, Outlet } from 'react-router'
import { PageBody, PageHeader } from '@/routes/AppLayout'
import { useIsSpaceOwner, useSpace, useSpaceLink } from '@/lib/space'
import { cn } from '@/lib/utils'

/** What a space shares: its members, models, computers, connectors, skills and secrets. */
const spaceSections = [
  { to: 'space', label: 'Members', icon: UsersIcon },
  { to: 'providers', label: 'Model providers', icon: PlugIcon },
  { to: 'computers', label: 'Computers', icon: ServerIcon },
  { to: 'connectors', label: 'Connectors', icon: CableIcon },
  { to: 'skills', label: 'Skills', icon: BookOpenIcon },
  { to: 'secrets', label: 'Secrets', icon: KeyRoundIcon, ownersOnly: true },
]

/** The signed-in person's own settings, the same in every space. */
const accountSections = [
  { to: 'profile', label: 'Profile', icon: UserIcon },
  { to: 'sessions', label: 'Sessions', icon: MonitorSmartphoneIcon },
]

/** Settings: a list of sections beside (or, on narrow screens, above) the open one. */
export function SettingsLayout() {
  const space = useSpace()
  const owner = useIsSpaceOwner()
  const link = useSpaceLink()
  const groups = [
    { label: space?.name ?? 'Space', sections: spaceSections.filter((section) => owner || !section.ownersOnly) },
    { label: 'Account', sections: accountSections },
  ]
  return (
    <>
      <PageHeader>
        <h1 className="text-sm font-medium">Settings</h1>
      </PageHeader>
      <PageBody>
        <div className="grid gap-6 md:grid-cols-[12rem_minmax(0,1fr)]">
          <nav aria-label="Settings" className="-mx-1 flex gap-1 overflow-x-auto md:mx-0 md:flex-col">
            {groups.map((group) => (
              <div key={group.label} className="contents md:mb-3 md:grid md:gap-1">
                <p className="hidden truncate px-2.5 pb-1 text-xs font-medium text-muted-foreground md:block">
                  {group.label}
                </p>
                {group.sections.map((section) => (
                  <NavLink
                    key={section.to}
                    to={link(`/settings/${section.to}`)}
                    className={({ isActive }) =>
                      cn(
                        'flex shrink-0 items-center gap-2 rounded-lg px-2.5 py-1.5 text-sm text-muted-foreground hover:bg-muted hover:text-foreground [&_svg]:size-4',
                        isActive && 'bg-muted font-medium text-foreground',
                      )
                    }
                  >
                    <section.icon />
                    {section.label}
                  </NavLink>
                ))}
              </div>
            ))}
          </nav>
          <div className="min-w-0">
            <Outlet />
          </div>
        </div>
      </PageBody>
    </>
  )
}

/** Shown on space settings pages to members, who use them but cannot change them. */
export function OwnersOnlyNote() {
  return (
    <p className="rounded-lg border border-dashed p-3 text-sm text-muted-foreground">
      Only owners of this space can change these settings.
    </p>
  )
}
