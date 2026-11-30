import { isProblem, loginMutation, problemMessage } from '@tuttofare/api'
import { useMutation } from '@tanstack/react-query'
import { KeyRoundIcon } from 'lucide-react'
import { useEffect, useEffectEvent, useState } from 'react'
import { Navigate, useLocation, useNavigate } from 'react-router'
import * as z from 'zod/mini'
import { AuthCard } from '@/components/AuthCard'
import { Field } from '@/components/Field'
import { Button } from '@/components/ui/button'
import { formText } from '@/lib/form'
import {
  browserSupportsPasskeyAutofill,
  browserSupportsPasskeys,
  isPasskeyCancel,
  passkeySignInMutation,
  signInWithPasskey,
} from '@/lib/passkeys'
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
        {/* `webauthn` lets the browser suggest passkeys here. */}
        <Field label="Email" name="email" type="email" autoComplete="email webauthn" required autoFocus />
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
      {/* Signing in re-renders this page, which then sends the person on to `from`. */}
      <PasskeySignIn />
    </AuthCard>
  )
}

/**
 * Passkey sign-in: offered in the email field's autofill while the page is open, and through a
 * button. Hidden when the browser or the server cannot do passkeys.
 */
function PasskeySignIn() {
  const [available, setAvailable] = useState(browserSupportsPasskeys)
  const [error, setError] = useState<unknown>(null)
  const failed = (reason: unknown) => {
    if (isProblem(reason) && reason.code === 'passkeys_unavailable') setAvailable(false)
    else if (!isPasskeyCancel(reason)) setError(reason)
  }
  const signIn = useMutation({
    ...passkeySignInMutation(),
    onMutate: () => setError(null),
    onSuccess: setCurrentUser,
    onError: failed,
  })

  if (!available) return null
  return (
    <div className="mt-4 grid gap-4">
      {/* The browser runs one passkey request at a time: autofill steps aside while the button's runs. */}
      {!signIn.isPending && <PasskeyAutofill onError={failed} />}
      <div className="flex items-center gap-3 text-xs text-muted-foreground">
        <span className="h-px flex-1 bg-border" />
        or
        <span className="h-px flex-1 bg-border" />
      </div>
      <Button type="button" variant="outline" disabled={signIn.isPending} onClick={() => signIn.mutate()}>
        <KeyRoundIcon />
        {signIn.isPending ? 'Waiting for your passkey…' : 'Sign in with a passkey'}
      </Button>
      {error !== null && (
        <p role="alert" className="text-sm text-destructive">
          {isProblem(error) && error.status === 401
            ? 'That passkey is not linked to an account here.'
            : problemMessage(error)}
        </p>
      )}
    </div>
  )
}

/**
 * Autofill waits as long as the page is open, but the server forgets a sign-in after five minutes,
 * so each request is replaced by a fresh one before then.
 */
const AUTOFILL_RENEW_MS = 4 * 60 * 1000

/** Waits, while mounted, for the person to pick a passkey from the email field's suggestions. */
function PasskeyAutofill({ onError }: { onError: (reason: unknown) => void }) {
  const failed = useEffectEvent(onError)
  useEffect(() => {
    const page = new AbortController()
    void (async () => {
      if (!(await browserSupportsPasskeyAutofill())) return
      while (!page.signal.aborted) {
        const round = AbortSignal.any([page.signal, AbortSignal.timeout(AUTOFILL_RENEW_MS)])
        try {
          setCurrentUser(await signInWithPasskey({ autofill: true, signal: round }))
          return
        } catch (reason) {
          if (round.aborted) continue
          failed(reason)
          // A refusal comes after the person picked a passkey: offer autofill again. Anything else
          // (no server, passkeys off) would only fail again at once.
          if (!(isProblem(reason) && (reason.status === 400 || reason.status === 401))) return
        }
      }
    })()
    return () => page.abort()
  }, [])
  return null
}
