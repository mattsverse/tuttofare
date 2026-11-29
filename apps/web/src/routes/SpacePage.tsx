import {
  createSpaceInviteMutation,
  deleteSpaceMutation,
  listSpaceInvitesOptions,
  listSpaceInvitesQueryKey,
  listSpaceMembersOptions,
  listSpaceMembersQueryKey,
  listSpacesQueryKey,
  problemMessage,
  removeSpaceMemberMutation,
  revokeSpaceInviteMutation,
  type Space,
  type SpaceMember,
  type SpaceRole,
  updateSpaceMemberMutation,
  updateSpaceMutation,
} from '@tuttofare/api'
import { useMutation, useQuery } from '@tanstack/react-query'
import { CopyIcon } from 'lucide-react'
import { useState } from 'react'
import { useNavigate } from 'react-router'
import { toast } from 'sonner'
import { zSpaceRole } from '@tuttofare/api/zod'
import { Field } from '@/components/Field'
import { Button } from '@/components/ui/button'
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from '@/components/ui/card'
import { formText } from '@/lib/form'
import { queryClient } from '@/lib/query'
import { useCurrentUser } from '@/lib/session'
import { useSpace, useSpacePath } from '@/lib/space'

const dateFormat = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium' })
const selectClass = 'h-8 rounded-lg border border-input bg-transparent px-2 text-sm dark:bg-input/30'
const roleLabels: Record<SpaceRole, string> = { owner: 'Owner', member: 'Member' }

/** Settings → Members: the space's name, who is in it, and invite links. */
export function SpacePage() {
  const space = useSpace()
  if (!space) return null
  const owner = space.role === 'owner'
  return (
    <div className="grid gap-6">
      {owner && <NameCard space={space} />}
      <MembersCard space={space} />
      {owner && <InvitesCard space={space} />}
      <LeaveCard space={space} />
    </div>
  )
}

function NameCard({ space }: { space: Space }) {
  const update = useMutation({
    ...updateSpaceMutation(),
    onSuccess: () => {
      toast.success('Renamed the space')
      return queryClient.invalidateQueries({ queryKey: listSpacesQueryKey() })
    },
  })
  return (
    <Card>
      <CardHeader>
        <CardTitle>Space</CardTitle>
        <CardDescription>
          Agents, connectors, model providers, computers and secrets belong to the space. Agents only see and message
          agents of their own space.
        </CardDescription>
      </CardHeader>
      <CardContent>
        <form
          className="flex items-end gap-2"
          onSubmit={(event) => {
            event.preventDefault()
            const name = formText(new FormData(event.currentTarget), 'name')
            update.mutate({ path: { space_id: space.id }, body: { name } })
          }}
        >
          <div className="flex-1">
            <Field label="Name" name="name" defaultValue={space.name} key={space.name} required maxLength={100} />
          </div>
          <Button type="submit" variant="outline" disabled={update.isPending}>
            Save
          </Button>
        </form>
        {update.isError && (
          <p role="alert" className="mt-2 text-sm text-destructive">
            {problemMessage(update.error)}
          </p>
        )}
      </CardContent>
    </Card>
  )
}

function MembersCard({ space }: { space: Space }) {
  const path = useSpacePath()
  const user = useCurrentUser()
  const members = useQuery(listSpaceMembersOptions(path))
  const refresh = () =>
    Promise.all([
      queryClient.invalidateQueries({ queryKey: listSpaceMembersQueryKey(path) }),
      queryClient.invalidateQueries({ queryKey: listSpacesQueryKey() }),
    ])
  const update = useMutation({
    ...updateSpaceMemberMutation(),
    onSuccess: refresh,
    onError: (error) => toast.error(problemMessage(error)),
  })
  const remove = useMutation({
    ...removeSpaceMemberMutation(),
    onSuccess: refresh,
    onError: (error) => toast.error(problemMessage(error)),
  })
  const owner = space.role === 'owner'

  return (
    <Card>
      <CardHeader>
        <CardTitle>Members</CardTitle>
        <CardDescription>
          Members make and use agents with the space's connectors and providers. Owners also manage those, the secrets
          and the members.
        </CardDescription>
      </CardHeader>
      <CardContent className="grid gap-3">
        {members.isError && <p className="text-sm text-destructive">{problemMessage(members.error)}</p>}
        {members.data?.map((member: SpaceMember) => {
          const self = member.user_id === user?.id
          const memberPath = { path: { space_id: space.id, user_id: member.user_id } }
          return (
            <div key={member.user_id} className="flex flex-wrap items-center gap-3 rounded-lg border p-3 text-sm">
              <div className="min-w-0 flex-1">
                <p className="truncate font-medium">
                  {member.name}
                  {self && <span className="text-muted-foreground"> (you)</span>}
                </p>
                <p className="truncate text-muted-foreground">
                  {member.email} · joined {dateFormat.format(member.joined_at)}
                </p>
              </div>
              {owner ? (
                <select
                  aria-label={`Role of ${member.name}`}
                  className={selectClass}
                  value={member.role}
                  disabled={update.isPending}
                  onChange={(event) => {
                    const role = zSpaceRole.safeParse(event.target.value)
                    if (role.success) update.mutate({ ...memberPath, body: { role: role.data } })
                  }}
                >
                  <option value="owner">Owner</option>
                  <option value="member">Member</option>
                </select>
              ) : (
                <span className="text-muted-foreground">{roleLabels[member.role]}</span>
              )}
              {owner && !self && (
                <Button
                  variant="outline"
                  size="sm"
                  onClick={() => {
                    if (confirm(`Remove ${member.name} from ${space.name}? What they made stays in the space.`)) {
                      remove.mutate(memberPath)
                    }
                  }}
                >
                  Remove
                </Button>
              )}
            </div>
          )
        })}
      </CardContent>
    </Card>
  )
}

function copyLink(url: string) {
  return navigator.clipboard.writeText(url).then(
    () => toast.success('Copied the invite link'),
    () => toast.error('Could not copy. Select the link and copy it.'),
  )
}

function InvitesCard({ space }: { space: Space }) {
  const path = useSpacePath()
  const invites = useQuery(listSpaceInvitesOptions(path))
  const [link, setLink] = useState<string | null>(null)
  const [role, setRole] = useState<SpaceRole>('member')
  const refresh = () => queryClient.invalidateQueries({ queryKey: listSpaceInvitesQueryKey(path) })
  const create = useMutation({
    ...createSpaceInviteMutation(),
    onSuccess: (created) => {
      setLink(created.url)
      return refresh()
    },
  })
  const revoke = useMutation({
    ...revokeSpaceInviteMutation(),
    onSuccess: refresh,
    onError: (error) => toast.error(problemMessage(error)),
  })

  return (
    <Card>
      <CardHeader>
        <CardTitle>Invite links</CardTitle>
        <CardDescription>
          A link lets one person join {space.name}, creating an account if they have none. It works once and for 7
          days. Send it privately: anyone with it can join.
        </CardDescription>
      </CardHeader>
      <CardContent className="grid gap-3">
        <div className="flex flex-wrap items-center gap-2">
          <select
            aria-label="Role for the invited person"
            className={selectClass}
            value={role}
            onChange={(event) => {
              const picked = zSpaceRole.safeParse(event.target.value)
              if (picked.success) setRole(picked.data)
            }}
          >
            <option value="member">As a member</option>
            <option value="owner">As an owner</option>
          </select>
          <Button size="sm" onClick={() => create.mutate({ ...path, body: { role } })} disabled={create.isPending}>
            {create.isPending ? 'Making…' : 'Make invite link'}
          </Button>
        </div>
        {create.isError && <p className="text-sm text-destructive">{problemMessage(create.error)}</p>}
        {link && (
          <div className="grid gap-2 rounded-lg border bg-muted/40 p-3 text-sm">
            <p className="text-muted-foreground">Copy it now: it is not shown again.</p>
            <div className="flex items-center gap-2">
              <code className="min-w-0 flex-1 truncate rounded bg-background px-2 py-1 select-all">{link}</code>
              <Button size="sm" variant="outline" onClick={() => void copyLink(link)}>
                <CopyIcon /> Copy
              </Button>
            </div>
          </div>
        )}
        {invites.data?.map((invite) => (
          <div key={invite.id} className="flex items-center gap-3 rounded-lg border p-3 text-sm">
            <div className="min-w-0 flex-1">
              <p>{roleLabels[invite.role]} invite</p>
              <p className="text-muted-foreground">
                {invite.created_by ? `By ${invite.created_by} · ` : ''}expires {dateFormat.format(invite.expires_at)}
              </p>
            </div>
            <Button
              variant="outline"
              size="sm"
              onClick={() => revoke.mutate({ path: { space_id: space.id, id: invite.id } })}
            >
              Revoke
            </Button>
          </div>
        ))}
      </CardContent>
    </Card>
  )
}

function LeaveCard({ space }: { space: Space }) {
  const navigate = useNavigate()
  const user = useCurrentUser()
  const leftOrDeleted = () => {
    void queryClient.invalidateQueries({ queryKey: listSpacesQueryKey() })
    void navigate('/', { replace: true })
  }
  const leave = useMutation({ ...removeSpaceMemberMutation(), onSuccess: leftOrDeleted })
  const remove = useMutation({ ...deleteSpaceMutation(), onSuccess: leftOrDeleted })
  const error = leave.error ?? remove.error
  return (
    <Card>
      <CardHeader>
        <CardTitle>{space.role === 'owner' ? 'Leave or delete' : 'Leave'}</CardTitle>
        <CardDescription>
          Leaving keeps what you made in the space. Deleting removes its connectors, providers and secrets, and needs
          its agents deleted first.
        </CardDescription>
      </CardHeader>
      <CardContent className="grid gap-3">
        <div className="flex flex-wrap gap-2">
          <Button
            variant="outline"
            disabled={!user || leave.isPending}
            onClick={() => {
              if (user && confirm(`Leave ${space.name}?`)) {
                leave.mutate({ path: { space_id: space.id, user_id: user.id } })
              }
            }}
          >
            Leave space
          </Button>
          {space.role === 'owner' && (
            <Button
              variant="destructive"
              disabled={remove.isPending}
              onClick={() => {
                if (confirm(`Delete ${space.name} for everyone? This cannot be undone.`)) {
                  remove.mutate({ path: { space_id: space.id } })
                }
              }}
            >
              Delete space
            </Button>
          )}
        </div>
        {error && (
          <p role="alert" className="text-sm text-destructive">
            {problemMessage(error)}
          </p>
        )}
      </CardContent>
    </Card>
  )
}
