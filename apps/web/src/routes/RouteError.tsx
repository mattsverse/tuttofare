import { isRouteErrorResponse, Link, useRouteError } from 'react-router'
import { AuthCard } from '@/components/AuthCard'

/** Shown instead of a blank page when rendering or loading a route throws. */
export function RouteError() {
  const error = useRouteError()
  const detail = isRouteErrorResponse(error)
    ? `${error.status} ${error.statusText}`
    : error instanceof Error
      ? error.message
      : undefined
  return (
    <AuthCard title="Something went wrong" description="This page failed to load.">
      <p className="text-sm text-muted-foreground">
        {detail && <span className="block break-words font-mono text-xs">{detail}</span>}
        <Link to="/" reloadDocument className="text-foreground underline underline-offset-4">
          Reload Tuttofare
        </Link>
      </p>
    </AuthCard>
  )
}
