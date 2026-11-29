import {
  type Agent,
  createTriggerMutation,
  discardSkillDraftMutation,
  getAgentQueryKey,
  getAgentSkillsQueryKey,
  listSkillsQueryKey,
  listTriggersQueryKey,
  problemMessage,
  type Skill,
  type SkillDraft,
  saveSkillDraftMutation,
} from '@tuttofare/api'
import { useMutation } from '@tanstack/react-query'
import { CalendarClockIcon, FlaskConicalIcon, GraduationCapIcon, XIcon } from 'lucide-react'
import { useId, useState } from 'react'
import { toast } from 'sonner'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Label } from '@/components/ui/label'
import { Textarea } from '@/components/ui/textarea'
import { queryClient } from '@/lib/query'

/** The browser's time zone, for routines made here. */
const TIMEZONE = new Intl.DateTimeFormat().resolvedOptions().timeZone

/** What the agent is told to run a saved skill: by Test, and by a routine made from it. */
function skillMessage(skill: Skill) {
  return `Use your skill “${skill.name}” to do this now.`
}

/** `map` without `id`. */
function without<T>(map: ReadonlyMap<string, T>, id: string): ReadonlyMap<string, T> {
  const next = new Map(map)
  next.delete(id)
  return next
}

interface DraftFields {
  name: string
  description: string
  body: string
}

/**
 * Skills the agent wrote up from what a person showed it (`status.skill_drafts`), to edit and save
 * or discard, and those saved here since, to test or run on a schedule.
 */
export function SkillDrafts({ agent, onSend }: { agent: Agent; onSend: (text: string) => void }) {
  const [saved, setSaved] = useState<Skill[]>([])
  // What the person submitted, by draft: a save that fails shows it again, not the agent's text.
  const [edits, setEdits] = useState<ReadonlyMap<string, DraftFields>>(() => new Map())
  // Drafts being saved: the server takes them off the status at once, but they stay on screen.
  const [saving, setSaving] = useState<ReadonlyMap<string, SkillDraft>>(() => new Map())
  const save = useMutation({
    ...saveSkillDraftMutation(),
    onSuccess: (skill, { path }) => {
      setSaving((current) => without(current, path.draft_id))
      setEdits((current) => without(current, path.draft_id))
      void queryClient.invalidateQueries({ queryKey: listSkillsQueryKey({ path: { space_id: agent.space_id } }) })
      void queryClient.invalidateQueries({ queryKey: getAgentSkillsQueryKey({ path: { id: agent.id } }) })
      void queryClient.invalidateQueries({ queryKey: getAgentQueryKey({ path: { id: agent.id } }) })
      setSaved((current) => [...current, skill])
    },
    onError: (error, { path }) => {
      setSaving((current) => without(current, path.draft_id))
      toast.error(problemMessage(error))
    },
  })
  const listed = new Set(agent.status.skill_drafts.map((draft) => draft.id))
  const drafts = [...agent.status.skill_drafts, ...[...saving.values()].filter((draft) => !listed.has(draft.id))]
  return (
    <>
      {drafts.map((draft) => (
        <DraftCard
          key={draft.id}
          agent={agent}
          draft={draft}
          fields={edits.get(draft.id) ?? draft}
          saving={saving.has(draft.id)}
          onSave={(fields) => {
            setEdits((current) => new Map(current).set(draft.id, fields))
            setSaving((current) => new Map(current).set(draft.id, draft))
            save.mutate({ path: { id: agent.id, draft_id: draft.id }, body: fields })
          }}
        />
      ))}
      {saved.map((skill) => (
        <SavedCard
          key={skill.id}
          agent={agent}
          skill={skill}
          onSend={onSend}
          onDismiss={() => setSaved((current) => current.filter((other) => other.id !== skill.id))}
        />
      ))}
    </>
  )
}

function DraftCard({
  agent,
  draft,
  fields,
  saving,
  onSave,
}: {
  agent: Agent
  draft: SkillDraft
  /** What the form starts from: the draft, or what the person last submitted. */
  fields: DraftFields
  saving: boolean
  onSave: (fields: DraftFields) => void
}) {
  const ids = { name: useId(), description: useId(), body: useId() }
  const discard = useMutation({
    ...discardSkillDraftMutation(),
    onSuccess: () => void queryClient.invalidateQueries({ queryKey: getAgentQueryKey({ path: { id: agent.id } }) }),
    onError: (error) => toast.error(problemMessage(error)),
  })
  const busy = saving || discard.isPending

  return (
    <form
      className="grid gap-3 rounded-xl border border-sky-500/40 bg-sky-500/5 p-4 text-sm"
      onSubmit={(event) => {
        event.preventDefault()
        const data = new FormData(event.currentTarget)
        const text = (field: string) => {
          const value = data.get(field)
          return typeof value === 'string' ? value : ''
        }
        onSave({ name: text('name'), description: text('description'), body: text('body') })
      }}
    >
      <p className="flex items-start gap-2 font-medium">
        <GraduationCapIcon className="mt-0.5 size-4 shrink-0 text-sky-500" />
        <span>Draft skill from what you showed {agent.name}. Check it, then save it.</span>
      </p>
      <div className="grid gap-1.5">
        <Label htmlFor={ids.name}>Name</Label>
        <Input id={ids.name} name="name" required maxLength={64} defaultValue={fields.name} />
      </div>
      <div className="grid gap-1.5">
        <Label htmlFor={ids.description}>When to use it</Label>
        <Textarea
          id={ids.description}
          name="description"
          required
          rows={2}
          maxLength={1024}
          defaultValue={fields.description}
        />
      </div>
      <div className="grid gap-1.5">
        <Label htmlFor={ids.body}>Steps</Label>
        <Textarea
          id={ids.body}
          name="body"
          required
          rows={10}
          defaultValue={fields.body}
          className="font-mono text-xs"
        />
      </div>
      <div className="flex flex-wrap gap-2">
        <Button type="submit" size="sm" disabled={busy}>
          {saving ? 'Saving…' : 'Save skill'}
        </Button>
        <Button
          type="button"
          size="sm"
          variant="outline"
          disabled={busy}
          onClick={() => discard.mutate({ path: { id: agent.id, draft_id: draft.id } })}
        >
          Discard
        </Button>
      </div>
    </form>
  )
}

function SavedCard({
  agent,
  skill,
  onSend,
  onDismiss,
}: {
  agent: Agent
  skill: Skill
  onSend: (text: string) => void
  onDismiss: () => void
}) {
  const message = skillMessage(skill)
  const [scheduling, setScheduling] = useState(false)
  const [schedule, setSchedule] = useState('0 9 * * Mon-Fri')
  const ids = { schedule: useId() }
  const create = useMutation({
    ...createTriggerMutation(),
    onSuccess: () => {
      void queryClient.invalidateQueries({ queryKey: listTriggersQueryKey({ path: { id: agent.id } }) })
      toast.success(`${agent.name} will use “${skill.name}” on that schedule.`)
      setScheduling(false)
    },
    onError: (error) => toast.error(problemMessage(error)),
  })

  return (
    <div className="grid gap-3 rounded-xl border border-emerald-500/40 bg-emerald-500/5 p-4 text-sm">
      <div className="flex items-start gap-2">
        <GraduationCapIcon className="mt-0.5 size-4 shrink-0 text-emerald-500" />
        <p className="flex-1 font-medium">
          Saved “{skill.name}” and turned it on for {agent.name}.
        </p>
        <Button variant="ghost" size="icon-xs" aria-label="Dismiss" onClick={onDismiss}>
          <XIcon />
        </Button>
      </div>
      <div className="flex flex-wrap gap-2">
        <Button
          size="sm"
          variant="outline"
          disabled={agent.status.state !== 'running'}
          onClick={() => onSend(message)}
          title="Ask the agent to do the task with its new skill"
        >
          <FlaskConicalIcon /> Test
        </Button>
        <Button size="sm" variant="outline" disabled={scheduling} onClick={() => setScheduling(true)}>
          <CalendarClockIcon /> Add to routine
        </Button>
      </div>
      {scheduling && (
        <form
          className="flex flex-wrap items-end gap-2"
          onSubmit={(event) => {
            event.preventDefault()
            create.mutate({
              path: { id: agent.id },
              body: { kind: 'schedule', name: skill.name, message, schedule, timezone: TIMEZONE },
            })
          }}
        >
          <div className="grid gap-1.5">
            <Label htmlFor={ids.schedule}>When (cron, {TIMEZONE})</Label>
            <Input
              id={ids.schedule}
              required
              value={schedule}
              onChange={(event) => setSchedule(event.target.value)}
              className="h-8 w-48 font-mono text-xs"
            />
          </div>
          <Button type="submit" size="sm" disabled={create.isPending}>
            Add schedule
          </Button>
          <Button type="button" size="sm" variant="ghost" onClick={() => setScheduling(false)}>
            Cancel
          </Button>
        </form>
      )}
    </div>
  )
}
