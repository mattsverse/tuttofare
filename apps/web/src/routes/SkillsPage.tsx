import {
  createSkillMutation,
  deleteSkillMutation,
  listAgentsOptions,
  listSkillsOptions,
  listSkillsQueryKey,
  problemMessage,
  updateSkillMutation,
  type Skill,
} from '@tuttofare/api'
import { useMutation, useQuery } from '@tanstack/react-query'
import { useId, useState } from 'react'
import { toast } from 'sonner'
import { Field } from '@/components/Field'
import { Button } from '@/components/ui/button'
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from '@/components/ui/card'
import { Label } from '@/components/ui/label'
import { Textarea } from '@/components/ui/textarea'
import { agentSkillLists } from '@/lib/agent-activity'
import { formText } from '@/lib/form'
import { queryClient } from '@/lib/query'
import { useSpacePath } from '@/lib/space'

const dateFormat = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium' })

/** The space's skills: instructions agents load when a task calls for them. */
export function SkillsPage() {
  const path = useSpacePath()
  const skills = useQuery(listSkillsOptions(path))
  const agents = useQuery(listAgentsOptions(path))
  /** The skill being edited, or `new` while one is being added. */
  const [editing, setEditing] = useState<Skill | 'new' | null>(null)
  const refresh = () => queryClient.invalidateQueries({ queryKey: listSkillsQueryKey(path) })
  const remove = useMutation({
    ...deleteSkillMutation(),
    // Agents that used it no longer do.
    onSuccess: () => Promise.all([refresh(), queryClient.invalidateQueries(agentSkillLists)]),
    onError: (error) => toast.error(problemMessage(error)),
  })
  const allow = useMutation({
    ...updateSkillMutation(),
    onSuccess: () => refresh(),
    onError: (error) => toast.error(problemMessage(error)),
  })
  const agentName = (id: string) => agents.data?.find((agent) => agent.id === id)?.name ?? 'an agent'

  return (
    <Card>
      <CardHeader>
        <CardTitle>Skills</CardTitle>
        <CardDescription>
          Instructions for a kind of task, such as how to ship a release. An agent sees the name and description of
          each skill turned on for it, and reads the rest when a task calls for it. Agents also save skills of their
          own as they learn: each save or delete waits for a person to approve it, and they can change only their own.
          Before an agent uses a skill, someone allows it in the agent's conversation, unless the skill is always
          allowed. Turn skills on per agent from the agent's panel.
        </CardDescription>
      </CardHeader>
      <CardContent className="grid gap-3">
        {skills.data?.length === 0 && editing === null && (
          <p className="text-sm text-muted-foreground">No skills yet.</p>
        )}
        {skills.data?.map((skill) =>
          typeof editing === 'object' && editing?.id === skill.id ? (
            <SkillForm key={skill.id} skill={skill} onDone={() => setEditing(null)} />
          ) : (
            <div key={skill.id} className="flex items-start gap-4 rounded-lg border p-3 text-sm">
              <div className="min-w-0 flex-1">
                <p className="flex min-w-0 items-center gap-2">
                  <span className="truncate font-mono">{skill.name}</span>
                  {skill.always_allowed_at != null && (
                    <span className="shrink-0 rounded-sm bg-muted px-1.5 text-xs text-muted-foreground">Always allowed</span>
                  )}
                </p>
                <p className="line-clamp-2 text-muted-foreground">{skill.description}</p>
                <p className="mt-1 text-xs text-muted-foreground">
                  {skill.created_by_agent_id ? `Saved by ${agentName(skill.created_by_agent_id)}` : 'Added by a person'}
                  {' · '}updated {dateFormat.format(skill.updated_at)}
                </p>
              </div>
              <div className="flex shrink-0 flex-wrap justify-end gap-2">
                <Button
                  variant="outline"
                  size="sm"
                  disabled={allow.isPending}
                  title={
                    skill.always_allowed_at == null
                      ? 'Let agents use it without asking'
                      : 'Ask a person before each use again'
                  }
                  onClick={() =>
                    allow.mutate({ path: { id: skill.id }, body: { always_allowed: skill.always_allowed_at == null } })
                  }
                >
                  {skill.always_allowed_at == null ? 'Always allow' : 'Ask before use'}
                </Button>
                <Button variant="outline" size="sm" onClick={() => setEditing(skill)}>
                  Edit
                </Button>
                <Button
                  variant="outline"
                  size="sm"
                  disabled={remove.isPending}
                  onClick={() => {
                    if (confirm(`Delete the skill ${skill.name}? Agents that use it stop seeing it.`))
                      remove.mutate({ path: { id: skill.id } })
                  }}
                >
                  Delete
                </Button>
              </div>
            </div>
          ),
        )}
        {editing === 'new' ? (
          <SkillForm onDone={() => setEditing(null)} />
        ) : (
          <Button variant="outline" size="sm" className="justify-self-start" onClick={() => setEditing('new')}>
            Add a skill
          </Button>
        )}
      </CardContent>
    </Card>
  )
}

/** Makes a skill, or edits `skill`. */
function SkillForm({ skill, onDone }: { skill?: Skill; onDone: () => void }) {
  const path = useSpacePath()
  const bodyId = useId()
  const descriptionId = useId()
  const onSuccess = async () => {
    await queryClient.invalidateQueries({ queryKey: listSkillsQueryKey(path) })
    onDone()
  }
  const create = useMutation({ ...createSkillMutation(), onSuccess })
  const update = useMutation({ ...updateSkillMutation(), onSuccess })
  const save = skill ? update : create

  return (
    <form
      className="grid gap-4 rounded-lg border p-3"
      onSubmit={(event) => {
        event.preventDefault()
        const data = new FormData(event.currentTarget)
        const body = {
          name: formText(data, 'name').trim(),
          description: formText(data, 'description'),
          body: formText(data, 'body'),
        }
        if (skill) update.mutate({ path: { id: skill.id }, body })
        else create.mutate({ ...path, body })
      }}
    >
      <Field
        label="Name"
        name="name"
        required
        maxLength={64}
        pattern="[a-z0-9]+(-[a-z0-9]+)*"
        title="Lowercase letters, digits and single hyphens"
        placeholder="release-notes"
        defaultValue={skill?.name}
        spellCheck={false}
        autoCapitalize="none"
      />
      <div className="grid gap-2">
        <Label htmlFor={descriptionId}>Description</Label>
        <Textarea
          id={descriptionId}
          name="description"
          required
          maxLength={1024}
          rows={2}
          placeholder="Write release notes from merged pull requests. Use when asked for a changelog or release notes."
          defaultValue={skill?.description}
        />
        <p className="text-xs text-muted-foreground">What it does and when to use it: agents pick skills by this.</p>
      </div>
      <div className="grid gap-2">
        <Label htmlFor={bodyId}>Instructions</Label>
        <Textarea
          id={bodyId}
          name="body"
          required
          rows={10}
          className="font-mono"
          placeholder={'# Release notes\n\n1. List the pull requests merged since the last tag.\n2. …'}
          defaultValue={skill?.body}
        />
        <p className="text-xs text-muted-foreground">Markdown, as the agent should follow it.</p>
      </div>
      {save.isError && (
        <p role="alert" className="text-sm text-destructive">
          {problemMessage(save.error)}
        </p>
      )}
      <div className="flex gap-2">
        <Button type="submit" size="sm" disabled={save.isPending}>
          {skill ? 'Save skill' : 'Add skill'}
        </Button>
        <Button type="button" variant="outline" size="sm" onClick={onDone}>
          Cancel
        </Button>
      </div>
    </form>
  )
}
