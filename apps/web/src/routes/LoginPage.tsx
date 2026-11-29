import { loginMutation, problemMessage } from '@tuttofare/api'
import { useMutation } from '@tanstack/react-query'
import { Navigate, useLocation, useNavigate } from 'react-router'
import * as z from 'zod/mini'
import { AuthCard } from '@/components/AuthCard'
import { Field } from '@/components/Field'
import { Button } from '@/components/ui/button'
import { formText } from '@/lib/form'
import { setCurrentUser, useCurrentUser } from '@/lib/session'

export function LoginPage() {
  const user = useCurrentUser()
  const navigate = useNavigate()
  // Set by RequireUser when it sends someone here.
  const from = z.object({ from: z.string() }).safeParse(useLocation().state).data?.from ?? '/'
  const login = useMutation({
    ...loginMutation(),
    onSuccess: (session) => {
      setCurrentUser(session.user)
      void navigate(from, { replace: true })
    },
  })

  if (user) return <Navigate to={from} replace />

  return (
    <AuthCard title="Sign in" description="Sign in to Tuttofare.">
      <form
        className="grid gap-4"
        onSubmit={(event) => {
          event.preventDefault()
          const form = new FormData(event.currentTarget)
          login.mutate({ body: { email: formText(form, 'email'), password: formText(form, 'password') } })
        }}
      >
        <Field label="Email" name="email" type="email" autoComplete="email" required autoFocus />
        <Field label="Password" name="password" type="password" autoComplete="current-password" required />
        {login.isError && (
          <p role="alert" className="text-sm text-destructive">
            {login.error.status === 401 ? 'Wrong email or password.' : problemMessage(login.error)}
          </p>
        )}
        <Button type="submit" disabled={login.isPending}>
          {login.isPending ? 'Signing in…' : 'Sign in'}
        </Button>
      </form>
    </AuthCard>
  )
}
