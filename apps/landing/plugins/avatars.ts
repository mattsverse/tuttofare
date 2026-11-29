import { readFile } from 'node:fs/promises'
import { createRequire } from 'node:module'
import { Avatar, Style } from '@dicebear/core'
import type { Plugin } from 'vite'

const ID = 'virtual:mock-avatars'
const require = createRequire(import.meta.url)

/** The agents the mockups show, drawn like the app draws them (DiceBear, style + seed). */
const AGENTS: Record<string, [style: string, seed: string]> = {
  release: ['bottts-neutral', 'release-captain'],
  inbox: ['bottts-neutral', 'inbox-triage-4'],
  digest: ['bottts-neutral', 'nightly-digest'],
  support: ['bottts-neutral', 'support-desk-2'],
  research: ['bottts-neutral', 'research-1'],
  tests: ['bottts-neutral', 'flaky-tests'],
  docs: ['bottts-neutral', 'docs-writer-7'],
}

/** Every mockup avatar as a `data:` URI, keyed like `AGENTS`. */
export async function renderAvatars(): Promise<Record<string, string>> {
  const entries = await Promise.all(
    Object.entries(AGENTS).map(async ([key, [style, seed]]) => {
      const definition: unknown = JSON.parse(await readFile(require.resolve(`@dicebear/styles/${style}.json`), 'utf8'))
      return [key, new Avatar(new Style(definition), { seed }).toDataUri()] as const
    }),
  )
  return Object.fromEntries(entries)
}

/**
 * `virtual:mock-avatars`: the mockups' agent avatars, rendered at build time so DiceBear never ships
 * to the browser.
 */
export function avatars(): Plugin {
  return {
    name: 'landing:avatars',
    resolveId: (id) => (id === ID ? `\0${ID}` : null),
    async load(id) {
      if (id !== `\0${ID}`) return null
      return `export default ${JSON.stringify(await renderAvatars())}`
    },
  }
}
