import { allDocs, type Doc } from 'content-collections'
import { DOC_GROUPS } from './doc-groups'

export type { Doc }

/** Every page in sidebar order: by group, then by `order`. */
export const docPages: Doc[] = allDocs.toSorted(
  (a, b) => DOC_GROUPS.indexOf(a.group) - DOC_GROUPS.indexOf(b.group) || a.order - b.order,
)

/** The docs sidebar: each group with its pages. */
export const docGroups = DOC_GROUPS.map((title) => ({
  title,
  pages: docPages.filter((page) => page.group === title),
}))

/** The page for `slug`, or undefined when there is none. */
export function findDoc(slug: string): Doc | undefined {
  return docPages.find((page) => page.slug === slug)
}

/** The pages before and after `slug`, for the links at the foot of a page. */
export function neighbours(slug: string) {
  const index = docPages.findIndex((page) => page.slug === slug)
  return { previous: docPages[index - 1], next: index === -1 ? undefined : docPages[index + 1] }
}
