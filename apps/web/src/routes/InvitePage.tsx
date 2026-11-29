import {
  acceptInviteMutation,
  listSpacesQueryKey,
  previewInviteOptions,
  problemMessage,
  signUpMutation,
} from '@tuttofare/api'
import { useMutation, useQuery } from '@tanstack/react-query'
import { Link, useNavigate, useSearchParams } from 'react-router'
import { AuthCard } from '@/components/AuthCard'
import { Field } from '@/components/Field'
import { Button } from '@/components/ui/button'
import { formText } from '@/lib/form'
import { queryClient } from '@/lib/query'
import { setCurrentUser, useCurrentUser } from '@/lib/session'

/** `/invite?token=…`: join a space, signing up first when needed. */
export function InvitePage() {
  const [params] = useSearchParams()
  const token = params.get('token') ?? ''
  const user = useCurrentUser()
  const preview = useQuery({ ...previewInviteOptions({ query: { token } }), enabled: token !== '', retry: false })

  if (!token || preview.isError) {
    return (
      <AuthCard title="Invite link" description="This invite link is not valid.">
        <p className="text-sm text-muted-foreground">
          {preview.isError ? problemMessage(preview.error) : 'The link is missing its token.'}{' '}
          <Link to="/" className="text-foreground underline underline-offset-4">
            Open Tuttofare
          </Link>
        </p>
      </AuthCard>
    )
  }
  if (!preview.data || user === undefined) return null

  const { space_name, role, invited_by } = preview.data
  const description = `${invited_by ?? 'Someone'} invited you to ${space_name} as ${role === 'owner' ? 'an owner' : 'a member'}.`
  return (
    <AuthCard title={`Join ${space_name}`} description={description}>
      {user ? <Accept token={token} email={user.email} /> : <SignUp token={token} />}
    </AuthCard>
  )
}

function Accept({ token, email }: { token: string; email: string }) {
  const navigate = useNavigate()
  const accept = useMutation({
    ...acceptInviteMutation(),
    onSuccess: (space) => {
      void queryClient.invalidateQueries({ queryKey: listSpacesQueryKey() })
      void navigate(`/s/${space.id}`, { replace: true })
    },
  })
  return (
    <div className="grid gap-4">
      <p className="text-sm text-muted-foreground">You are signed in as {email}.</p>
      {accept.isError && (
        <p role="alert" className="text-sm text-destructive">
          {problemMessage(accept.error)}
        </p>
      )}
      <Button onClick={() => accept.mutate({ body: { token } })} disabled={accept.isPending}>
        {accept.isPending ? 'Joining…' : 'Join'}
      </Button>
    </div>
  )
}

function SignUp({ token }: { token: string }) {
  const navigate = useNavigate()
  const signUp = useMutation({
    ...signUpMutation(),
    onSuccess: (session) => {
      setCurrentUser(session.user)
      void navigate('/', { replace: true })
    },
  })
  return (
    <form
      className="grid gap-4"
      onSubmit={(event) => {
        event.preventDefault()
        const form = new FormData(event.currentTarget)
        signUp.mutate({
          body: {
            invite_token: token,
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
      {signUp.isError && (
        <p role="alert" className="text-sm text-destructive">
          {problemMessage(signUp.error)}
        </p>
      )}
      <Button type="submit" disabled={signUp.isPending}>
        {signUp.isPending ? 'Creating…' : 'Create account and join'}
      </Button>
      <p className="text-sm text-muted-foreground">
        Already have an account?{' '}
        <Link
          to="/login"
          state={{ from: `/invite?token=${encodeURIComponent(token)}` }}
          className="text-foreground underline underline-offset-4"
        >
          Sign in
        </Link>
      </p>
    </form>
  )
}
