import {
  getAgentSkillsOptions,
  getAgentSkillsQueryKey,
  listSkillsOptions,
  problemMessage,
  setAgentSkillsMutation,
  type Skill,
} from '@tuttofare/api'
import { useMutation, useQuery } from '@tanstack/react-query'
import { useId } from 'react'
import { toast } from 'sonner'
import {
  Combobox,
  ComboboxChip,
  ComboboxChips,
  ComboboxChipsInput,
  ComboboxContent,
  ComboboxEmpty,
  ComboboxItem,
  ComboboxList,
  ComboboxValue,
  useComboboxAnchor,
} from '@/components/ui/combobox'
import { SpaceLink } from '@/components/SpaceLink'
import { queryClient } from '@/lib/query'
import { useSpacePath } from '@/lib/space'

/** Whether `skill` matches what the person typed, by name or description. */
function matches(skill: Skill, query: string) {
  const q = query.trim().toLowerCase()
  return !q || skill.name.includes(q) || skill.description.toLowerCase().includes(q)
}

/** Which of the space's skills this agent uses: chips, with a searchable list to add more. */
export function AgentSkills({ agentId }: { agentId: string }) {
  const path = { path: { id: agentId } }
  const inputId = useId()
  const anchor = useComboboxAnchor()
  const skills = useQuery(listSkillsOptions(useSpacePath()))
  const chosen = useQuery(getAgentSkillsOptions(path))
  const set = useMutation({
    ...setAgentSkillsMutation(),
    onSuccess: (result) => queryClient.setQueryData(getAgentSkillsQueryKey(path), result),
    onError: (error) => toast.error(problemMessage(error)),
  })
  const ids = set.isPending ? set.variables.body.skill_ids : (chosen.data?.skill_ids ?? [])
  const all = skills.data ?? []
  const chosenIds = new Set(ids)
  const selected = all.filter((skill) => chosenIds.has(skill.id))

  return (
    <div className="grid gap-3">
      <label htmlFor={inputId} className="text-sm font-medium text-muted-foreground">
        Skills
      </label>
      {skills.data?.length === 0 && (
        <p className="text-xs text-muted-foreground">
          Teach the agent how to do a kind of task. Write skills in{' '}
          <SpaceLink to="/settings/skills" className="underline underline-offset-2">
            Skills
          </SpaceLink>
          , or let the agent save its own.
        </p>
      )}
      {all.length > 0 && chosen.data && (
        <Combobox<Skill, true>
          multiple
          // Each change sends the whole selection: one at a time, so none overwrites a later one.
          disabled={set.isPending}
          items={all}
          value={selected}
          onValueChange={(next) => set.mutate({ ...path, body: { skill_ids: next.map((skill) => skill.id) } })}
          filter={matches}
          itemToStringLabel={(skill) => skill.name}
          itemToStringValue={(skill) => skill.id}
          isItemEqualToValue={(skill, other) => skill.id === other.id}
          autoHighlight
        >
          <ComboboxChips ref={anchor}>
            <ComboboxValue>
              {(value: Skill[]) =>
                value.map((skill) => (
                  <ComboboxChip key={skill.id} aria-label={skill.name} className="font-mono">
                    {skill.name}
                  </ComboboxChip>
                ))
              }
            </ComboboxValue>
            <ComboboxChipsInput
              id={inputId}
              placeholder={selected.length === 0 ? 'Search skills to turn on' : 'Add a skill…'}
            />
          </ComboboxChips>
          <ComboboxContent anchor={anchor}>
            <ComboboxEmpty>No skill matches.</ComboboxEmpty>
            <ComboboxList>
              {(skill: Skill) => (
                <ComboboxItem key={skill.id} value={skill}>
                  <div className="grid min-w-0 flex-1">
                    <span className="truncate font-mono">{skill.name}</span>
                    <span className="line-clamp-2 text-xs text-muted-foreground">{skill.description}</span>
                  </div>
                </ComboboxItem>
              )}
            </ComboboxList>
          </ComboboxContent>
        </Combobox>
      )}
    </div>
  )
}
