import {
  finishPasskeyRegistration,
  finishPasskeySignIn,
  type PasskeyInfo,
  startPasskeyRegistration,
  startPasskeySignIn,
  type User,
} from '@tuttofare/api'
import { mutationOptions } from '@tanstack/react-query'
import * as z from 'zod/mini'

// The server sends WebAuthn options in their standard JSON form. These schemas keep the parts
// browsers understand; anything else (webauthn-rs also asks for `uvm` and `credProtect`) is dropped.

const requirement = z.enum(['discouraged', 'preferred', 'required'])

const descriptor = z.object({
  id: z.string(),
  type: z.string(),
  transports: z.optional(z.array(z.string())),
})

const creationOptions = z.object({
  publicKey: z.object({
    rp: z.object({ id: z.optional(z.string()), name: z.string() }),
    user: z.object({ id: z.string(), name: z.string(), displayName: z.string() }),
    challenge: z.string(),
    pubKeyCredParams: z.array(z.object({ type: z.literal('public-key'), alg: z.number() })),
    timeout: z.optional(z.number()),
    excludeCredentials: z.optional(z.array(descriptor)),
    authenticatorSelection: z.optional(
      z.object({
        authenticatorAttachment: z.optional(z.enum(['platform', 'cross-platform'])),
        requireResidentKey: z.optional(z.boolean()),
        residentKey: z.optional(requirement),
        userVerification: z.optional(requirement),
      }),
    ),
    attestation: z.optional(z.string()),
    extensions: z.optional(z.object({ credProps: z.optional(z.boolean()) })),
  }),
})

const requestOptions = z.object({
  publicKey: z.object({
    challenge: z.string(),
    rpId: z.optional(z.string()),
    timeout: z.optional(z.number()),
    userVerification: z.optional(z.string()),
    allowCredentials: z.optional(z.array(descriptor)),
  }),
})

/** Whether this browser can use passkeys with the server's JSON options. */
export function browserSupportsPasskeys(): boolean {
  return typeof PublicKeyCredential !== 'undefined' && 'parseRequestOptionsFromJSON' in PublicKeyCredential
}

/** Whether the browser offers passkeys in the autofill of a field marked `autocomplete="… webauthn"`. */
export async function browserSupportsPasskeyAutofill(): Promise<boolean> {
  return browserSupportsPasskeys() && (await PublicKeyCredential.isConditionalMediationAvailable())
}

/** True for a prompt the person dismissed or the page aborted: nothing to report. */
export function isPasskeyCancel(error: unknown): boolean {
  return error instanceof DOMException && (error.name === 'NotAllowedError' || error.name === 'AbortError')
}

/** Creates a passkey on this device and adds it to the signed-in account. */
export async function addPasskey(name: string): Promise<PasskeyInfo> {
  const { data: challenge } = await startPasskeyRegistration({ throwOnError: true })
  const { publicKey } = creationOptions.parse(challenge.options)
  const credential = await navigator.credentials.create({
    publicKey: PublicKeyCredential.parseCreationOptionsFromJSON(publicKey),
  })
  if (!(credential instanceof PublicKeyCredential)) throw new Error('The browser did not create a passkey.')
  const { data } = await finishPasskeyRegistration({
    body: { ceremony_id: challenge.ceremony_id, name, credential: { ...credential.toJSON() } },
    throwOnError: true,
  })
  return data
}

/**
 * Signs in with a passkey the person picks. `autofill` waits for them to choose one from the
 * email field's suggestions instead of opening the browser's dialog.
 */
export async function signInWithPasskey({ autofill, signal }: { autofill: boolean; signal?: AbortSignal }): Promise<User> {
  const { data: challenge } = await startPasskeySignIn({ signal, throwOnError: true })
  const { publicKey } = requestOptions.parse(challenge.options)
  const credential = await navigator.credentials.get({
    publicKey: PublicKeyCredential.parseRequestOptionsFromJSON(publicKey),
    mediation: autofill ? 'conditional' : 'optional',
    signal,
  })
  if (!(credential instanceof PublicKeyCredential)) throw new Error('The browser did not return a passkey.')
  const { data } = await finishPasskeySignIn({
    body: { ceremony_id: challenge.ceremony_id, credential: { ...credential.toJSON() } },
    throwOnError: true,
  })
  return data.user
}

/** Signing in through the browser's passkey dialog, like the generated `loginMutation()`. */
export function passkeySignInMutation() {
  return mutationOptions({ mutationFn: () => signInWithPasskey({ autofill: false }) })
}
