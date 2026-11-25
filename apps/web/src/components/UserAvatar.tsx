import type { User } from '@tuttofare/api'
import { AgentAvatar } from '@/components/AgentAvatar'

/** A person's DiceBear avatar, fixed by their id. Decorative: always shown next to their name. */
export function UserAvatar({ user, className }: { user: Pick<User, 'id'>; className?: string }) {
  return <AgentAvatar avatar={{ style: 'notionists-neutral', seed: user.id }} className={className} />
}
