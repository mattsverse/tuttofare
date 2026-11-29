import { Link } from '@tanstack/react-router'

export function NotFound() {
  return (
    <main className="mx-auto grid max-w-md flex-1 place-content-center gap-3 px-4 py-24 text-center">
      <p className="text-6xl font-semibold tracking-[-0.04em]">404</p>
      <p className="text-muted-foreground">This page does not exist.</p>
      <Link to="/" className="text-sm font-medium underline underline-offset-4">
        Back home
      </Link>
    </main>
  )
}
