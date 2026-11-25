import type { ComponentProps } from 'react'
import { Link } from 'react-router'
import { useSpaceLink } from '@/lib/space'

/** A link inside the current space: `to="/agents/x"` opens `/s/<space>/agents/x`. */
export function SpaceLink({ to, ...props }: Omit<ComponentProps<typeof Link>, 'to'> & { to: string }) {
  const link = useSpaceLink()
  return <Link to={link(to)} {...props} />
}
