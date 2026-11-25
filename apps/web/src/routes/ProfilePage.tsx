import { logoutMutation } from '@tuttofare/api'
import { useMutation } from '@tanstack/react-query'
import { UserAvatar } from '@/components/UserAvatar'
import { Button } from '@/components/ui/button'
import { Card, CardContent, CardHeader, CardTitle } from '@/components/ui/card'
import { queryClient } from '@/lib/query'
import { setCurrentUser, useCurrentUser } from '@/lib/session'

const dateFormat = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium' })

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
        <Button variant="outline" size="sm" className="justify-self-start" onClick={() => logout.mutate({})}>
          Sign out
        </Button>
      </CardContent>
    </Card>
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
