/** The app's mark (apps/web/public/favicon.svg). */
export function Logo({ className }: { className?: string }) {
  return (
    <svg viewBox="0 0 32 32" aria-hidden className={className}>
      <rect width="32" height="32" rx="8" className="fill-foreground" />
      <path
        d="M8 21h16M10 21a6 6 0 0 1 12 0M16 13v-2"
        className="stroke-background"
        strokeWidth="2"
        fill="none"
        strokeLinecap="round"
      />
    </svg>
  )
}
