import type { Avatar } from '@tuttofare/api'
import { useAvatarUri } from '@/lib/avatars'
import { cn } from '@/lib/utils'

/** An agent's DiceBear avatar. Decorative: always shown next to the agent's name. */
export function AgentAvatar({ avatar, className }: { avatar: Avatar; className?: string }) {
  const uri = useAvatarUri(avatar)
  return (
    <span className={cn('inline-flex size-8 shrink-0 overflow-hidden rounded-full bg-muted', className)}>
      {uri && <img src={uri} alt="" className="size-full" draggable={false} />}
    </span>
  )
}
