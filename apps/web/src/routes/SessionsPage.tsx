import { listSessionsOptions, listSessionsQueryKey, revokeSessionMutation } from '@tuttofare/api'
import { useMutation, useQuery } from '@tanstack/react-query'
import { toast } from 'sonner'
import { Button } from '@/components/ui/button'
import { Card, CardContent, CardHeader, CardTitle } from '@/components/ui/card'
import { queryClient } from '@/lib/query'

const dateFormat = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'short' })

export function SessionsPage() {
  const sessions = useQuery(listSessionsOptions())
  const revoke = useMutation({
    ...revokeSessionMutation(),
    onSuccess: () => {
      toast.success('Session signed out')
      return queryClient.invalidateQueries({ queryKey: listSessionsQueryKey() })
    },
  })

  return (
    <Card>
      <CardHeader>
        <CardTitle>Sessions</CardTitle>
      </CardHeader>
      <CardContent className="grid gap-3">
        {sessions.data?.map((session) => (
          <div key={session.id} className="flex items-center gap-4 rounded-lg border p-3 text-sm">
            <div className="min-w-0 flex-1">
              <p className="truncate font-medium">{session.user_agent ?? 'Unknown client'}</p>
              <p className="text-muted-foreground">
                Last active {dateFormat.format(session.last_seen_at)}
                {session.current && ' · this browser'}
              </p>
            </div>
            {!session.current && (
              <Button variant="outline" size="sm" onClick={() => revoke.mutate({ path: { id: session.id } })}>
                Sign out
              </Button>
            )}
          </div>
        ))}
      </CardContent>
    </Card>
  )
}
