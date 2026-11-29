import type { Avatar, AvatarStyle } from '@tuttofare/api'
import { avatarStyles } from '@/lib/avatars'
import { formText } from '@/lib/form'

export interface AgentFieldValues {
  name: string
  description: string
  avatar: Avatar
  model: string
  instructions: string
  /** Left out for sub-agents, which cannot have their own. */
  max_subagents?: number
}

/** Reads back the inputs `AgentFields` rendered into `form`. */
export function readAgentFields(form: HTMLFormElement): AgentFieldValues {
  const data = new FormData(form)
  const text = (name: string) => formText(data, name)
  return {
    name: text('name'),
    description: text('description'),
    avatar: { style: avatarStyle(text('avatar_style')), seed: text('avatar_seed') },
    model: text('model'),
    instructions: text('instructions'),
    ...(data.has('max_subagents') && { max_subagents: Number(text('max_subagents')) }),
  }
}

/** The picked style, or the first one if the form sent something else. */
function avatarStyle(value: string): AvatarStyle {
  return (avatarStyles.find((style) => style.id === value) ?? avatarStyles[0]).id
}
