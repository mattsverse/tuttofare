import { completeSetupMutation, getSetupStatusOptions, problemMessage } from '@tuttofare/api'
import { useMutation, useQuery } from '@tanstack/react-query'
import { Navigate, useNavigate, useSearchParams } from 'react-router'
import { AuthCard } from '@/components/AuthCard'
import { Field } from '@/components/Field'
import { Button } from '@/components/ui/button'
import { formText } from '@/lib/form'
import { setCurrentUser } from '@/lib/session'

export function SetupPage() {
  const [params] = useSearchParams()
  const navigate = useNavigate()
  const status = useQuery(getSetupStatusOptions())
  const setup = useMutation({
    ...completeSetupMutation(),
    onSuccess: (session) => {
      setCurrentUser(session.user)
      void navigate('/', { replace: true })
    },
  })
  const token = params.get('token') ?? ''

  if (status.data && !status.data.required) return <Navigate to="/login" replace />

  return (
    <AuthCard title="Set up Tuttofare" description="Create the admin account.">
      {!token ? (
        <p className="text-sm text-muted-foreground">Open the setup link the server printed when it started.</p>
      ) : (
        <form
          className="grid gap-4"
          onSubmit={(event) => {
            event.preventDefault()
            const form = new FormData(event.currentTarget)
            setup.mutate({
              body: {
                token,
                name: formText(form, 'name'),
                email: formText(form, 'email'),
                password: formText(form, 'password'),
              },
            })
          }}
        >
          <Field label="Name" name="name" autoComplete="name" required autoFocus />
          <Field label="Email" name="email" type="email" autoComplete="email" required />
          <Field label="Password" name="password" type="password" autoComplete="new-password" minLength={10} required />
          {setup.isError && (
            <p role="alert" className="text-sm text-destructive">
              {setup.error.status === 403 ? 'This setup link is no longer valid.' : problemMessage(setup.error)}
            </p>
          )}
          <Button type="submit" disabled={setup.isPending}>
            {setup.isPending ? 'Creating…' : 'Create account'}
          </Button>
        </form>
      )}
    </AuthCard>
  )
}
