import {
  type Computer,
  type ComputerProviderKind,
  createComputerMutation,
  deleteComputerMutation,
  getComputerOptions,
  getComputerQueryKey,
  listComputerProvidersOptions,
  problemMessage,
  sleepComputerMutation,
  updateComputerMutation,
  wakeComputerMutation,
} from '@tuttofare/api'
import { useMutation, useQuery } from '@tanstack/react-query'
import { MonitorIcon, ScreenShareIcon } from 'lucide-react'
import { useId, useState } from 'react'
import { toast } from 'sonner'
import { ComputerScreen } from '@/components/ComputerScreen'
import { Field } from '@/components/Field'
import { Button } from '@/components/ui/button'
import { Label } from '@/components/ui/label'
import { formText } from '@/lib/form'
import { queryClient } from '@/lib/query'
import { cn } from '@/lib/utils'
import { SpaceLink } from '@/components/SpaceLink'
import { useSpacePath } from '@/lib/space'

const dateFormat = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'short' })
const onError = (error: unknown) => toast.error(problemMessage(error))

/** The agent's own Linux box: give it one, wake it, put it to sleep or delete it. */
export function AgentComputer({ agentId, agentName }: { agentId: string; agentName: string }) {
  const path = { path: { id: agentId } }
  const computer = useQuery({ ...getComputerOptions(path), refetchInterval: 15_000 })
  const [adding, setAdding] = useState(false)
  const set = (value: Computer | null) => queryClient.setQueryData(getComputerQueryKey(path), { computer: value })

  return (
    <div className="grid gap-3">
      <h3 className="text-sm font-medium text-muted-foreground">Computer</h3>
      {computer.data?.computer ? (
        <ComputerCard computer={computer.data.computer} agentName={agentName} onChanged={set} />
      ) : adding ? (
        <NewComputerForm
          agentId={agentId}
          onCancel={() => setAdding(false)}
          onCreated={(created) => {
            setAdding(false)
            set(created)
          }}
        />
      ) : (
        computer.data && (
          <>
            <p className="text-xs text-muted-foreground">
              A Linux box only this agent uses, to install packages, run programs and keep files, with a desktop you can
              watch and take over. It sleeps when idle and wakes when the agent needs it. Choose where computers run in{' '}
              <SpaceLink to="/settings/computers" className="underline underline-offset-2">
                Settings
              </SpaceLink>
              .
            </p>
            <Button variant="outline" size="sm" className="justify-self-start" onClick={() => setAdding(true)}>
              <MonitorIcon /> Add computer
            </Button>
          </>
        )
      )}
    </div>
  )
}

function ComputerCard({
  computer,
  agentName,
  onChanged,
}: {
  computer: Computer
  agentName: string
  onChanged: (computer: Computer | null) => void
}) {
  const path = { path: { id: computer.agent_id } }
  const [watching, setWatching] = useState(false)
  const wake = useMutation({ ...wakeComputerMutation(), onSuccess: onChanged, onError })
  const sleep = useMutation({ ...sleepComputerMutation(), onSuccess: onChanged, onError })
  const update = useMutation({
    ...updateComputerMutation(),
    onSuccess: (updated) => {
      onChanged(updated)
      toast.success('Saved')
    },
    onError,
  })
  const remove = useMutation({ ...deleteComputerMutation(), onSuccess: () => onChanged(null), onError })
  const awake = computer.state === 'awake'
  const busy = wake.isPending || sleep.isPending || remove.isPending

  return (
    <div className="grid gap-3 rounded-lg border p-3 text-sm">
      <div className="flex flex-wrap items-start gap-3">
        <div className="min-w-0 flex-1">
          <p className="flex items-center gap-2 font-medium">
            <span
              aria-hidden
              className={cn('size-2 rounded-full', awake ? 'bg-emerald-500' : 'bg-muted-foreground/40')}
            />
            {wake.isPending ? 'Waking…' : sleep.isPending ? 'Going to sleep…' : awake ? 'Awake' : 'Asleep'}
          </p>
          <p className="truncate text-muted-foreground">
            {computer.provider} · <code>{computer.image}</code>
          </p>
          <p className="text-xs text-muted-foreground">
            {computer.last_active_at != null ? `Last used ${dateFormat.format(computer.last_active_at)}` : 'Not used yet'}
          </p>
          {computer.last_error && <p className="text-xs break-words text-destructive">{computer.last_error}</p>}
        </div>
        <div className="flex flex-wrap gap-1">
          <Button variant="outline" size="xs" disabled={busy} onClick={() => setWatching(true)}>
            <ScreenShareIcon /> Screen
          </Button>
          {awake ? (
            <Button variant="ghost" size="xs" disabled={busy} onClick={() => sleep.mutate(path)}>
              Sleep
            </Button>
          ) : (
            <Button variant="ghost" size="xs" disabled={busy} onClick={() => wake.mutate(path)}>
              Wake
            </Button>
          )}
          <Button
            variant="ghost"
            size="xs"
            className="text-destructive"
            disabled={busy}
            onClick={() => {
              if (confirm('Delete the computer and every file on it?')) remove.mutate(path)
            }}
          >
            Delete
          </Button>
        </div>
      </div>
      <form
        className="flex items-end gap-2"
        onSubmit={(event) => {
          event.preventDefault()
          const minutes = Number(new FormData(event.currentTarget).get('auto_sleep_minutes'))
          update.mutate({ ...path, body: { auto_sleep_minutes: minutes } })
        }}
      >
        <div className="flex-1">
          <Field
            key={computer.auto_sleep_minutes}
            label="Sleep after idle minutes (0 = never)"
            name="auto_sleep_minutes"
            type="number"
            min={0}
            max={10080}
            required
            defaultValue={computer.auto_sleep_minutes}
          />
        </div>
        <Button type="submit" size="sm" variant="outline" disabled={update.isPending}>
          Save
        </Button>
      </form>
      <ComputerScreen
        agentId={computer.agent_id}
        agentName={agentName}
        mode={computer.screen}
        open={watching}
        onOpenChange={setWatching}
      />
    </div>
  )
}

function NewComputerForm({
  agentId,
  onCancel,
  onCreated,
}: {
  agentId: string
  onCancel: () => void
  onCreated: (computer: Computer) => void
}) {
  const providers = useQuery(listComputerProvidersOptions(useSpacePath()))
  const [chosen, setKind] = useState<ComputerProviderKind | null>(null)
  // Until the person picks another, the default from Settings.
  const kind = chosen ?? (providers.data?.find((provider) => provider.default) ?? providers.data?.[0])?.kind ?? null
  const providerId = useId()
  const create = useMutation({ ...createComputerMutation(), onSuccess: onCreated })
  const selected = providers.data?.find((provider) => provider.kind === kind)

  return (
    <form
      className="grid gap-4 rounded-lg border p-3"
      onSubmit={(event) => {
        event.preventDefault()
        if (!kind) return
        const data = new FormData(event.currentTarget)
        const image = formText(data, 'image').trim()
        create.mutate({
          path: { id: agentId },
          body: { provider: kind, image: image || null, auto_sleep_minutes: Number(data.get('auto_sleep_minutes')) },
        })
      }}
    >
      <div className="grid gap-2">
        <Label htmlFor={providerId}>Provider</Label>
        <select
          id={providerId}
          value={kind ?? ''}
          onChange={(event) => {
            const picked = providers.data?.find((provider) => provider.kind === event.target.value)
            if (picked) setKind(picked.kind)
          }}
          className="h-8 rounded-lg border border-input bg-transparent px-2 text-sm dark:bg-input/30"
        >
          {providers.data?.map((provider) => (
            <option key={provider.kind} value={provider.kind} disabled={!provider.available}>
              {provider.name}
              {provider.available ? '' : ' (not available)'}
            </option>
          ))}
        </select>
        {selected && !selected.available && (
          <p className="text-xs break-words text-destructive">
            {selected.detail}
{' '}
            <SpaceLink to="/settings/computers" className="underline underline-offset-2">
              Set up in Settings
            </SpaceLink>
          </p>
        )}
      </div>
      <div className="grid gap-1">
        <Field key={kind} label="Image" name="image" placeholder={selected?.default_image} spellCheck={false} />
        {selected && <p className="text-xs text-muted-foreground">{selected.image_hint}</p>}
      </div>
      <Field
        label="Sleep after idle minutes (0 = never)"
        name="auto_sleep_minutes"
        type="number"
        min={0}
        max={10080}
        required
        defaultValue={15}
      />
      <p className="text-xs text-muted-foreground">
        The agent restarts to get its computer tools; its conversation is kept. The box is made the first time it
        wakes.
      </p>
      {create.isError && (
        <p role="alert" className="text-sm text-destructive">
          {problemMessage(create.error)}
        </p>
      )}
      <div className="flex gap-2">
        <Button type="submit" size="sm" disabled={create.isPending || !selected?.available}>
          Add computer
        </Button>
        <Button type="button" variant="ghost" size="sm" onClick={onCancel}>
          Cancel
        </Button>
      </div>
    </form>
  )
}
