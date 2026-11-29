// DiceBear avatars, drawn in the browser from a style and a seed. The renderer and each style's
// definition are separate chunks, loaded the first time an avatar needs them.
import type { Avatar, AvatarStyle } from '@tuttofare/api'
import type { Style } from '@dicebear/core'
import { useEffect, useState } from 'react'

/** Every style the server accepts, in the order the picker shows them. */
export const avatarStyles: { id: AvatarStyle; label: string; load: () => Promise<{ default: unknown }> }[] = [
  { id: 'bottts-neutral', label: 'Bots', load: () => import('@dicebear/styles/bottts-neutral.json') },
  { id: 'pixelbot', label: 'Pixel bots', load: () => import('@dicebear/styles/pixelbot.json') },
  { id: 'voxel-bot', label: 'Voxel bots', load: () => import('@dicebear/styles/voxel-bot.json') },
  { id: 'thumbs', label: 'Thumbs', load: () => import('@dicebear/styles/thumbs.json') },
  { id: 'notionists-neutral', label: 'Sketches', load: () => import('@dicebear/styles/notionists-neutral.json') },
  { id: 'lorelei-neutral', label: 'Faces', load: () => import('@dicebear/styles/lorelei-neutral.json') },
  { id: 'glass', label: 'Glass', load: () => import('@dicebear/styles/glass.json') },
  { id: 'shapes', label: 'Shapes', load: () => import('@dicebear/styles/shapes.json') },
]

type DiceBear = typeof import('@dicebear/core')

let dicebear: Promise<DiceBear> | undefined
let renderer: DiceBear | undefined
const loaded = new Map<AvatarStyle, Style>()
const loading = new Map<AvatarStyle, Promise<Style>>()
const uris = new Map<string, string>()

function loadStyle(id: AvatarStyle): Promise<Style> {
  let promise = loading.get(id)
  if (!promise) {
    const entry = avatarStyles.find((style) => style.id === id) ?? avatarStyles[0]
    dicebear ??= import('@dicebear/core').catch((error: unknown) => {
      dicebear = undefined
      throw error
    })
    promise = Promise.all([dicebear, entry.load()]).then(([core, module]) => {
      renderer = core
      const style = new core.Style(module.default)
      loaded.set(id, style)
      return style
    })
    // A failed chunk load may succeed later.
    promise.catch(() => loading.delete(id))
    loading.set(id, promise)
  }
  return promise
}

function render(style: Style, avatar: Avatar): string | undefined {
  const key = `${avatar.style}\n${avatar.seed}`
  let uri = uris.get(key)
  if (!uri && renderer) {
    uri = new renderer.Avatar(style, { seed: avatar.seed }).toDataUri()
    uris.set(key, uri)
  }
  return uri
}

/** The avatar as a `data:` URI, or undefined while its style loads. */
export function useAvatarUri(avatar: Avatar): string | undefined {
  const [, setVersion] = useState(0)
  const style = loaded.get(avatar.style)
  useEffect(() => {
    if (style) return undefined
    let current = true
    loadStyle(avatar.style).then(
      () => current && setVersion((version) => version + 1),
      () => {},
    )
    return () => {
      current = false
    }
  }, [avatar.style, style])
  return style ? render(style, avatar) : undefined
}

/** A short random seed, for a new look. */
export function randomSeed(): string {
  return crypto.randomUUID().slice(0, 8)
}
