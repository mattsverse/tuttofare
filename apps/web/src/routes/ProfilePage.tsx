import {
  type ChannelKind,
  listChatAccountsOptions,
  listChatAccountsQueryKey,
  logoutMutation,
  problemMessage,
  unlinkChatAccountMutation,
} from '@tuttofare/api'
import { useMutation, useQuery } from '@tanstack/react-query'
import { toast } from 'sonner'
import { UserAvatar } from '@/components/UserAvatar'
import { Button } from '@/components/ui/button'
import { Card, CardContent, CardHeader, CardTitle } from '@/components/ui/card'
import { queryClient } from '@/lib/query'
import { setCurrentUser, useCurrentUser } from '@/lib/session'

const dateFormat = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium' })

const platformLabels: Record<ChannelKind, string> = { telegram: 'Telegram', discord: 'Discord', slack: 'Slack' }

export function ProfilePage() {
  const user = useCurrentUser()
  const logout = useSignOut()
  if (!user) return null

  return (
    <Card>
      <CardHeader>
        <CardTitle>Profile</CardTitle>
      </CardHeader>
      <CardContent className="grid gap-4">
        <div className="flex items-center gap-4">
          <UserAvatar user={user} className="size-16" />
          <div className="min-w-0 text-sm">
            <p className="truncate text-base font-medium">{user.name}</p>
            <p className="truncate text-muted-foreground">{user.email}</p>
            <p className="text-muted-foreground">
              {user.role === 'admin' ? 'Admin' : 'Member'} since {dateFormat.format(user.created_at)}
            </p>
          </div>
        </div>
        <ChatAccounts />
        <Button variant="outline" size="sm" className="justify-self-start" onClick={() => logout.mutate({})}>
          Sign out
        </Button>
      </CardContent>
    </Card>
  )
}

/** The person's linked chat accounts, which agents' bots answer. Linking happens from an agent's Chat apps. */
function ChatAccounts() {
  const accounts = useQuery(listChatAccountsOptions())
  const unlink = useMutation({
    ...unlinkChatAccountMutation(),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: listChatAccountsQueryKey() }),
    onError: (error) => toast.error(problemMessage(error)),
  })
  if (!accounts.data?.length) return null

  return (
    <div className="grid gap-2">
      <h3 className="text-sm font-medium text-muted-foreground">Chat accounts</h3>
      <ul className="grid gap-1 text-sm">
        {accounts.data.map((account) => (
          <li key={account.kind} className="flex items-center justify-between gap-2">
            <span className="min-w-0 truncate">
              {platformLabels[account.kind]}: {account.display_name}
            </span>
            <Button
              variant="ghost"
              size="xs"
              disabled={unlink.isPending}
              onClick={() => unlink.mutate({ path: { kind: account.kind } })}
            >
              Unlink
            </Button>
          </li>
        ))}
      </ul>
    </div>
  )
}

/** Signs this browser out and forgets everything it loaded. */
export function useSignOut() {
  return useMutation({
    ...logoutMutation(),
    onSettled: () => {
      queryClient.clear()
      setCurrentUser(null)
    },
  })
}
