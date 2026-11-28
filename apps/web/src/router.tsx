import { createBrowserRouter, Navigate, Outlet, useLocation } from 'react-router'
import { useCurrentUser } from '@/lib/session'
import { AppLayout, PageBody, PageHeader } from '@/routes/AppLayout'
import { AgentPage } from '@/routes/AgentPage'
import { AgentsPage } from '@/routes/AgentsPage'
import { ComputersPage } from '@/routes/ComputersPage'
import { ConnectorsPage } from '@/routes/ConnectorsPage'
import { InvitePage } from '@/routes/InvitePage'
import { LoginPage } from '@/routes/LoginPage'
import { ProfilePage } from '@/routes/ProfilePage'
import { ProvidersPage } from '@/routes/ProvidersPage'
import { SecretsPage } from '@/routes/SecretsPage'
import { SessionsPage } from '@/routes/SessionsPage'
import { SettingsLayout } from '@/routes/SettingsLayout'
import { SetupPage } from '@/routes/SetupPage'
import { SkillsPage } from '@/routes/SkillsPage'
import { SpacePage } from '@/routes/SpacePage'
import { RouteError } from '@/routes/RouteError'
import { NewSpacePage, SpaceGate, SpaceRedirect } from '@/routes/SpaceRoutes'

/** Pages that scroll as a whole, under a bar with the sidebar toggle. */
function PageFrame() {
  return (
    <>
      <PageHeader />
      <PageBody>
        <Outlet />
      </PageBody>
    </>
  )
}

function RequireUser() {
  const user = useCurrentUser()
  const location = useLocation()
  if (user === undefined) return null
  if (user === null) {
    return <Navigate to="/login" replace state={{ from: location.pathname + location.search }} />
  }
  return <Outlet />
}

export const router = createBrowserRouter([
  {
    // One error boundary for every page; nested routes bubble up to it.
    ErrorBoundary: RouteError,
    children: [
      { path: '/login', element: <LoginPage /> },
      { path: '/setup', element: <SetupPage /> },
      { path: '/invite', element: <InvitePage /> },
      {
        element: <RequireUser />,
        children: [
          // Links without a space open in the space last used.
          { index: true, element: <SpaceRedirect /> },
          { path: 'settings/*', element: <SpaceRedirect /> },
          { path: 'new-space', element: <NewSpacePage /> },
          {
            path: 's/:spaceId',
            element: <SpaceGate />,
            children: [
              {
                element: <AppLayout />,
                children: [
                  { path: 'agents/:id', element: <AgentPage /> },
                  {
                    element: <PageFrame />,
                    children: [{ index: true, element: <AgentsPage /> }],
                  },
                  {
                    path: 'settings',
                    element: <SettingsLayout />,
                    children: [
                      { index: true, element: <Navigate to="space" replace /> },
                      { path: 'space', element: <SpacePage /> },
                      { path: 'providers', element: <ProvidersPage /> },
                      { path: 'computers', element: <ComputersPage /> },
                      { path: 'connectors', element: <ConnectorsPage /> },
                      { path: 'skills', element: <SkillsPage /> },
                      { path: 'secrets', element: <SecretsPage /> },
                      { path: 'profile', element: <ProfilePage /> },
                      { path: 'sessions', element: <SessionsPage /> },
                    ],
                  },
                ],
              },
            ],
          },
        ],
      },
      { path: '*', element: <Navigate to="/" replace /> },
    ],
  },
])
