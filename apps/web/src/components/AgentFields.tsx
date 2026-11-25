import type { Avatar, AvatarStyle } from '@tuttofare/api'
import { ShuffleIcon } from 'lucide-react'
import { useId, useState } from 'react'
import { AgentAvatar } from '@/components/AgentAvatar'
import { Field } from '@/components/Field'
import { ModelPicker } from '@/components/ModelPicker'
import { Button } from '@/components/ui/button'
import { Label } from '@/components/ui/label'
import { Textarea } from '@/components/ui/textarea'
import { avatarStyles, randomSeed } from '@/lib/avatars'
import { cn } from '@/lib/utils'

export interface AgentFieldValues {
  name: string
  description: string
  avatar: Avatar
  model: string
  instructions: string
  /** Left out for sub-agents, which cannot have their own. */
  max_subagents?: number
}

/**
 * Avatar, name, description, model, instructions and sub-agent limit inputs. Read them back with
 * `readAgentFields`. Sub-agents get no limit input: they cannot have sub-agents of their own.
 */
export function AgentFields({ defaults, subagent = false }: { defaults?: AgentFieldValues; subagent?: boolean }) {
  const descriptionId = useId()
  const instructionsId = useId()
  return (
    <>
      <AvatarPicker defaultValue={defaults?.avatar} />
      <Field label="Name" name="name" required maxLength={100} defaultValue={defaults?.name} placeholder="Research assistant" />
      <div className="grid gap-2">
        <Label htmlFor={descriptionId}>Description</Label>
        <Textarea
          id={descriptionId}
          name="description"
          rows={2}
          maxLength={500}
          defaultValue={defaults?.description}
          placeholder="What this agent is for. Other agents read it to decide whether to message this one. The agent can update it too."
        />
      </div>
      <ModelPicker name="model" defaultValue={defaults?.model} />
      <div className="grid gap-2">
        <Label htmlFor={instructionsId}>Instructions</Label>
        <Textarea
          id={instructionsId}
          name="instructions"
          rows={4}
          defaultValue={defaults?.instructions}
          placeholder="Added to the system prompt. Who the agent is, what it works on, how it should answer."
        />
      </div>
      {!subagent && (
        <div className="grid gap-1">
          <Field
            label="Sub-agents at once"
            name="max_subagents"
            type="number"
            required
            min={0}
            max={20}
            step={1}
            defaultValue={defaults?.max_subagents ?? 5}
            className="w-24"
          />
          <p className="text-xs text-muted-foreground">
            How many helpers the agent may run at the same time for work that would block it. 0 turns them off.
          </p>
        </div>
      )}
    </>
  )
}

function AvatarPicker({ defaultValue }: { defaultValue?: Avatar }) {
  const [avatar, setAvatar] = useState<Avatar>(() => defaultValue ?? { style: 'bottts-neutral', seed: randomSeed() })
  const labelId = useId()
  return (
    <div className="grid gap-2">
      <span id={labelId} className="text-sm leading-none font-medium">
        Avatar
      </span>
      <input type="hidden" name="avatar_style" value={avatar.style} />
      <input type="hidden" name="avatar_seed" value={avatar.seed} />
      <div className="flex flex-wrap items-center gap-3">
        <AgentAvatar avatar={avatar} className="size-16" />
        <div role="radiogroup" aria-labelledby={labelId} className="flex flex-wrap gap-1.5">
          {avatarStyles.map((style) => (
            <button
              key={style.id}
              type="button"
              role="radio"
              aria-checked={avatar.style === style.id}
              aria-label={style.label}
              title={style.label}
              onClick={() => setAvatar({ ...avatar, style: style.id })}
              className={cn(
                'rounded-full p-0.5 ring-2 ring-transparent transition-shadow outline-none focus-visible:ring-ring/50',
                avatar.style === style.id && 'ring-primary',
              )}
            >
              <AgentAvatar avatar={{ style: style.id, seed: avatar.seed }} className="size-9" />
            </button>
          ))}
        </div>
        <Button type="button" variant="outline" size="sm" onClick={() => setAvatar({ ...avatar, seed: randomSeed() })}>
          <ShuffleIcon />
          Shuffle
        </Button>
      </div>
    </div>
  )
}

export function readAgentFields(form: HTMLFormElement): AgentFieldValues {
  const data = new FormData(form)
  const text = (name: string) => String(data.get(name) ?? '')
  return {
    name: text('name'),
    description: text('description'),
    avatar: { style: text('avatar_style') as AvatarStyle, seed: text('avatar_seed') },
    model: text('model'),
    instructions: text('instructions'),
    ...(data.has('max_subagents') && { max_subagents: Number(text('max_subagents')) }),
  }
}
