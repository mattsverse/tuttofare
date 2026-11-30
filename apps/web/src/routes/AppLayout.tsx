import { Outlet } from 'react-router'
import { AgentsSidebar } from '@/components/AgentsSidebar'
import { SidebarInset, SidebarProvider, SidebarTrigger } from '@/components/ui/sidebar'
import { TooltipProvider } from '@/components/ui/tooltip'
import { useAgentStatusStream } from '@/lib/agent-activity'
import { useSpaceId } from '@/lib/space'

export function AppLayout() {
  useAgentStatusStream(useSpaceId())
  return (
    <TooltipProvider>
      <SidebarProvider>
        <AgentsSidebar />
        <SidebarInset className="h-svh min-w-0">
          <Outlet />
        </SidebarInset>
      </SidebarProvider>
    </TooltipProvider>
  )
}

/**
 * A page's top bar: the sidebar toggle, then the page's own title and actions. It is the `header`
 * container, so its contents can adapt to its width (the sidebar and side panels take room too).
 */
export function PageHeader({ children }: { children?: React.ReactNode }) {
  return (
    <header className="@container/header flex h-14 shrink-0 items-center gap-3 border-b px-4">
      <SidebarTrigger className="-ml-1" />
      {children}
    </header>
  )
}

/** A scrolling page body for the settings and list pages. */
export function PageBody({ children }: { children: React.ReactNode }) {
  return (
    <div className="min-h-0 flex-1 overflow-y-auto">
      <div className="mx-auto max-w-4xl px-4 py-8">{children}</div>
    </div>
  )
}
