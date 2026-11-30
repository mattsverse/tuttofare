import {
  type ChannelKind,
  deletePasskeyMutation,
  listChatAccountsOptions,
  listChatAccountsQueryKey,
  listPasskeysOptions,
  listPasskeysQueryKey,
  logoutMutation,
  problemMessage,
  unlinkChatAccountMutation,
} from '@tuttofare/api'
import { useMutation, useQuery } from '@tanstack/react-query'
import { KeyRoundIcon } from 'lucide-react'
import { toast } from 'sonner'
import { UserAvatar } from '@/components/UserAvatar'
import { Button } from '@/components/ui/button'
import { Card, CardContent, CardHeader, CardTitle } from '@/components/ui/card'
import { Input } from '@/components/ui/input'
import { formText } from '@/lib/form'
import { addPasskey, browserSupportsPasskeys, isPasskeyCancel } from '@/lib/passkeys'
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
        <Passkeys />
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

const refreshPasskeys = () => queryClient.invalidateQueries({ queryKey: listPasskeysQueryKey() })

/** The passkeys the person can sign in with, and adding one from this device. */
function Passkeys() {
  const passkeys = useQuery(listPasskeysOptions())
  const add = useMutation({
    mutationFn: addPasskey,
    onSuccess: (passkey) => {
      toast.success(`Added ${passkey.name}.`)
      return refreshPasskeys()
    },
    onError: (error) => {
      if (!isPasskeyCancel(error)) toast.error(problemMessage(error))
    },
  })
  const remove = useMutation({
    ...deletePasskeyMutation(),
    onSuccess: refreshPasskeys,
    onError: (error) => toast.error(problemMessage(error)),
  })

  return (
    <div className="grid gap-2">
      <h3 className="text-sm font-medium text-muted-foreground">Passkeys</h3>
      {passkeys.data?.length ? (
        <ul className="grid gap-1 text-sm">
          {passkeys.data.map((passkey) => (
            <li key={passkey.id} className="flex items-center justify-between gap-2">
              <span className="min-w-0">
                <span className="block truncate">{passkey.name}</span>
                <span className="block text-xs text-muted-foreground">
                  Added {dateFormat.format(passkey.created_at)}
                  {passkey.last_used_at != null && ` · last used ${dateFormat.format(passkey.last_used_at)}`}
                </span>
              </span>
              <Button
                variant="ghost"
                size="xs"
                disabled={remove.isPending}
                onClick={() => remove.mutate({ path: { id: passkey.id } })}
              >
                Remove
              </Button>
            </li>
          ))}
        </ul>
      ) : (
        passkeys.isSuccess && (
          <p className="text-sm text-muted-foreground">Sign in with your fingerprint, face or device PIN instead of a password.</p>
        )
      )}
      {browserSupportsPasskeys() && (
        <form
          className="flex gap-2"
          onSubmit={(event) => {
            event.preventDefault()
            const form = event.currentTarget
            add.mutate(formText(new FormData(form), 'name'), { onSuccess: () => form.reset() })
          }}
        >
          <Input name="name" aria-label="Passkey name" placeholder="Name, like “Work laptop”" maxLength={100} />
          <Button type="submit" variant="outline" disabled={add.isPending}>
            <KeyRoundIcon />
            {add.isPending ? 'Adding…' : 'Add a passkey'}
          </Button>
        </form>
      )}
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
