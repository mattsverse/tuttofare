import { createSpaceMutation, listSpacesOptions, listSpacesQueryKey, problemMessage } from '@tuttofare/api'
import { useMutation, useQuery } from '@tanstack/react-query'
import { useEffect } from 'react'
import { Navigate, Outlet, useLocation, useNavigate, useParams } from 'react-router'
import { AuthCard } from '@/components/AuthCard'
import { Field } from '@/components/Field'
import { Button } from '@/components/ui/button'
import { formText } from '@/lib/form'
import { queryClient } from '@/lib/query'
import { lastSpace, rememberSpace } from '@/lib/space'

/**
 * Pages under `/s/:spaceId`. A space the person does not belong to (left, removed, deleted)
 * sends them to `/`, which picks another.
 */
export function SpaceGate() {
  const { spaceId = '' } = useParams()
  const spaces = useQuery(listSpacesOptions())
  const member = spaces.data?.some((space) => space.id === spaceId)
  useEffect(() => {
    if (member) rememberSpace(spaceId)
  }, [member, spaceId])
  if (spaces.isError) throw spaces.error
  if (!spaces.data) return null
  if (!member) return <Navigate to="/" replace />
  return <Outlet />
}

/**
 * Links without a space (`/`, `/settings/…`): opens the same path in the space last open, or the
 * first one. Someone in no space yet makes one.
 */
export function SpaceRedirect() {
  const spaces = useQuery(listSpacesOptions())
  const { pathname, search } = useLocation()
  if (spaces.isError) throw spaces.error
  if (!spaces.data) return null
  const last = lastSpace()
  const space = spaces.data.find((candidate) => candidate.id === last) ?? spaces.data[0]
  if (!space) return <NewSpacePage />
  const rest = pathname === '/' ? '' : pathname
  return <Navigate to={`/s/${space.id}${rest}${search}`} replace />
}

/** `/new-space`, and `/` for someone in no space yet: name a space and open it. */
export function NewSpacePage() {
  const navigate = useNavigate()
  const spaces = useQuery(listSpacesOptions())
  const first = spaces.data?.length === 0
  const create = useMutation({
    ...createSpaceMutation(),
    onSuccess: (space) => {
      void queryClient.invalidateQueries({ queryKey: listSpacesQueryKey() })
      void navigate(`/s/${space.id}`, { replace: true })
    },
  })
  return (
    <AuthCard
      title="Make a space"
      description={
        first
          ? 'Agents, connectors and keys live in spaces. You are not in one yet: make one, or open an invite link someone sent you.'
          : 'A space has its own agents, connectors, model providers and secrets. You will be its owner and can invite others.'
      }
    >
      <form
        className="grid gap-4"
        onSubmit={(event) => {
          event.preventDefault()
          create.mutate({ body: { name: formText(new FormData(event.currentTarget), 'name') } })
        }}
      >
        <Field label="Name" name="name" defaultValue={first ? 'Personal' : ''} required maxLength={100} autoFocus />
        {create.isError && (
          <p role="alert" className="text-sm text-destructive">
            {problemMessage(create.error)}
          </p>
        )}
        <Button type="submit" disabled={create.isPending}>
          {create.isPending ? 'Making…' : 'Make space'}
        </Button>
        {!first && (
          <Button type="button" variant="ghost" onClick={() => navigate(-1)}>
            Cancel
          </Button>
        )}
      </form>
    </AuthCard>
  )
}
