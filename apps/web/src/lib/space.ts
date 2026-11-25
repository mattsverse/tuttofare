import { listSpacesOptions, type Space } from '@tuttofare/api'
import { useQuery } from '@tanstack/react-query'
import { useCallback } from 'react'
import { useParams } from 'react-router'

// The space this browser last opened, so `/` and links without a space land there.
const LAST_SPACE_KEY = 'tuttofare:space'

export function rememberSpace(id: string) {
  try {
    localStorage.setItem(LAST_SPACE_KEY, id)
  } catch {
    // Private mode or full storage: `/` opens the first space instead.
  }
}

export function lastSpace(): string | null {
  try {
    return localStorage.getItem(LAST_SPACE_KEY)
  } catch {
    return null
  }
}

/** The space of the current page (`/s/:spaceId/…`). Only for pages under a space. */
export function useSpaceId(): string {
  const { spaceId } = useParams()
  if (!spaceId) throw new Error('useSpaceId is only for pages under /s/:spaceId')
  return spaceId
}

/** The current space, as the signed-in person sees it. `undefined` while loading. */
export function useSpace(): Space | undefined {
  const spaceId = useSpaceId()
  const spaces = useQuery(listSpacesOptions())
  return spaces.data?.find((space) => space.id === spaceId)
}

/** Whether the signed-in person owns the current space, and so manages its settings. */
export function useIsSpaceOwner(): boolean {
  return useSpace()?.role === 'owner'
}

/** The `{ path: { space_id } }` option of the current space, for space-scoped API calls. */
export function useSpacePath() {
  return { path: { space_id: useSpaceId() } }
}

/** Builds app links inside the current space: `to('/agents/x')` is `/s/<space>/agents/x`. */
export function useSpaceLink(): (path: string) => string {
  const spaceId = useSpaceId()
  return useCallback((path: string) => `/s/${spaceId}${path}`, [spaceId])
}
