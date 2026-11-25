// Tuttofare's typed API client. Everything under `generated/` comes from the server's OpenAPI
// document (`just api`); this file only configures the shared client.
import { client } from './generated/client.gen'
import type { Problem } from './generated/types.gen'

export * from './generated/sdk.gen'
export * from './generated/types.gen'
export * from './generated/@tanstack/react-query.gen'
export { client }

export interface ConfigureOptions {
  /** Defaults to same origin: the server serves the web app, and Vite proxies `/api` in dev. */
  baseUrl?: string
  /** For non-browser clients: sent as `Authorization: Bearer`. Read on every request. */
  token?: () => string | null | undefined
  /** Called when a request fails with 401, e.g. to send the person to the sign-in page. */
  onUnauthorized?: (request: Request) => void
}

let unauthorizedHandler: ConfigureOptions['onUnauthorized']
let configured = false

export function configureApi(options: ConfigureOptions = {}) {
  client.setConfig({ baseUrl: options.baseUrl ?? '', credentials: 'same-origin' })
  unauthorizedHandler = options.onUnauthorized
  if (configured) return
  configured = true
  client.interceptors.request.use((request) => {
    const token = options.token?.()
    if (token) request.headers.set('Authorization', `Bearer ${token}`)
    return request
  })
  client.interceptors.response.use((response, request) => {
    if (response.status === 401) unauthorizedHandler?.(request)
    return response
  })
}

export function isProblem(value: unknown): value is Problem {
  return typeof value === 'object' && value !== null && 'code' in value && 'status' in value
}

/** A message for a failed request: the server's detail when it sent one. */
export function problemMessage(error: unknown, fallback = 'Something went wrong.'): string {
  if (isProblem(error)) return error.detail ?? error.title
  if (error instanceof Error) return error.message
  return fallback
}
