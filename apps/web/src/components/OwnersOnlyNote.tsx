/** Shown on space settings to members, who use them but cannot change them. */
export function OwnersOnlyNote() {
  return (
    <p className="rounded-lg border border-dashed p-3 text-sm text-muted-foreground">
      Only owners of this space can change these settings.
    </p>
  )
}
