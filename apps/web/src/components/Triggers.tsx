import {
  type Trigger,
  type TriggerKind,
  type Watch,
  type WatchSource,
  checkConnectorMutation,
  createTriggerMutation,
  deleteTriggerMutation,
  listConnectorsOptions,
  listTriggersOptions,
  listTriggersQueryKey,
  problemMessage,
  rotateWebhookTokenMutation,
  runTriggerMutation,
  updateTriggerMutation,
} from '@tuttofare/api'
import { useMutation, useQuery } from '@tanstack/react-query'
import { PlusIcon } from 'lucide-react'
import { useId, useState } from 'react'
import { toast } from 'sonner'
import { zTriggerKind } from '@tuttofare/api/zod'
import * as z from 'zod/mini'
import { Field } from '@/components/Field'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Label } from '@/components/ui/label'
import { Textarea } from '@/components/ui/textarea'
import { formText } from '@/lib/form'
import { queryClient } from '@/lib/query'
import { cn } from '@/lib/utils'
import { useSpacePath } from '@/lib/space'

const dateFormat = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'short' })
const localZone = Intl.DateTimeFormat().resolvedOptions().timeZone

const kindLabels: Record<TriggerKind, string> = {
  schedule: 'Schedule',
  webhook: 'Webhook',
  watch: 'When something changes',
}

const sources: { value: WatchSource; label: string; target: string; placeholder: string }[] = [
  { value: 'files', label: 'Files or folders on the computer', target: 'Paths, one per line', placeholder: '/root/work/reports' },
  { value: 'url', label: 'An HTTPS endpoint', target: 'URL', placeholder: 'https://example.com/status.json' },
  { value: 'command', label: "A command's output", target: 'Command', placeholder: 'git -C /root/work/app log -1 --format=%H' },
  { value: 'tool', label: 'An integration tool', target: 'Tool', placeholder: 'list_files' },
]

const watchTargetLabels: Record<WatchSource, string> = { files: 'Paths', url: 'URL', command: 'Command', tool: 'Tool' }

/** One line under the trigger's name: what kind it is and when it runs. */
function summarize(trigger: Trigger) {
  const parts = [kindLabels[trigger.kind]]
  if (trigger.kind === 'watch' && trigger.watch) {
    const minutes = trigger.watch.interval_minutes
    parts.push(minutes === 1 ? 'every minute' : `every ${minutes} min`)
  }
  if (trigger.kind === 'webhook') parts.push('runs on POST')
  if (!trigger.enabled) parts.push('paused')
  return parts.join(' · ')
}

/** Label/value rows describing what the trigger runs on. */
function details(trigger: Trigger): [string, string][] {
  if (trigger.kind === 'schedule') {
    const rows: [string, string][] = [['Cron', `${trigger.schedule ?? ''} (${trigger.timezone ?? 'UTC'})`]]
    if (trigger.enabled && trigger.next_run_at != null) rows.push(['Next', dateFormat.format(trigger.next_run_at)])
    return rows
  }
  if (trigger.kind === 'watch' && trigger.watch) {
    const rows: [string, string][] = [[watchTargetLabels[trigger.watch.source], trigger.watch.target]]
    if (trigger.watch.fields && trigger.watch.fields.length > 0) rows.push(['Compares', trigger.watch.fields.join(', ')])
    return rows
  }
  return []
}

/** Schedules and webhooks that message the agent without anyone typing. */
export function Triggers({ agentId }: { agentId: string }) {
  const path = { path: { id: agentId } }
  const triggers = useQuery({ ...listTriggersOptions(path), refetchInterval: 15_000 })
  const [adding, setAdding] = useState(false)
  // A webhook URL holds its secret and is only returned once.
  const [revealed, setRevealed] = useState<{ name: string; url: string } | null>(null)
  const refresh = () => queryClient.invalidateQueries({ queryKey: listTriggersQueryKey(path) })

  return (
    <div className="grid gap-3">
      <div className="flex items-center justify-between gap-2">
        <h3 className="text-sm font-medium text-muted-foreground">Triggers</h3>
        <Button
          variant="ghost"
          size="icon-sm"
          aria-label="Add trigger"
          title="Add trigger"
          onClick={() => setAdding(true)}
          disabled={adding}
        >
          <PlusIcon />
        </Button>
      </div>
      <p className="text-xs text-muted-foreground">
        Message the agent on a schedule, when another service calls a webhook, or when something it watches changes.
        Stopped agents are skipped.
      </p>
      {revealed && <WebhookUrl {...revealed} onDone={() => setRevealed(null)} />}
      {triggers.data?.length === 0 && !adding && <p className="text-sm text-muted-foreground">No triggers yet.</p>}
      {triggers.data?.map((trigger) => (
        <TriggerRow
          key={trigger.id}
          trigger={trigger}
          onChanged={refresh}
          onUrl={(url) => setRevealed({ name: trigger.name, url })}
        />
      ))}
      {adding && (
        <NewTriggerForm
          agentId={agentId}
          onCancel={() => setAdding(false)}
          onCreated={(trigger, url) => {
            setAdding(false)
            if (url) setRevealed({ name: trigger.name, url })
            void refresh()
          }}
        />
      )}
    </div>
  )
}

function TriggerRow({ trigger, onChanged, onUrl }: { trigger: Trigger; onChanged: () => void; onUrl: (url: string) => void }) {
  const path = { path: { id: trigger.id } }
  const update = useMutation({ ...updateTriggerMutation(), onSuccess: onChanged, onError: (e) => toast.error(problemMessage(e)) })
  const remove = useMutation({ ...deleteTriggerMutation(), onSuccess: onChanged })
  const run = useMutation({
    ...runTriggerMutation(),
    onSuccess: (result) => {
      toast(`${trigger.name}: ${result.result}`)
      onChanged()
    },
    onError: (e) => toast.error(problemMessage(e)),
  })
  const rotate = useMutation({
    ...rotateWebhookTokenMutation(),
    onSuccess: (result) => result.webhook_url && onUrl(result.webhook_url),
  })
  const failed = trigger.last_result?.startsWith('failed') || trigger.last_result?.startsWith('skipped')
  const rows = details(trigger)

  return (
    <div className="grid gap-3 rounded-lg border p-3 text-sm">
      <div className={cn('grid gap-3', !trigger.enabled && 'opacity-60')}>
        <div className="min-w-0">
          <p className="font-medium wrap-break-word">{trigger.name}</p>
          <p className="text-xs text-muted-foreground">{summarize(trigger)}</p>
        </div>
        {rows.length > 0 && (
          <dl className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-3 gap-y-1 text-xs">
            {rows.map(([label, value]) => (
              <div key={label} className="contents">
                <dt className="text-muted-foreground">{label}</dt>
                <dd className="font-mono whitespace-pre-line wrap-anywhere">{value}</dd>
              </div>
            ))}
          </dl>
        )}
        {trigger.message && (
          <p className="line-clamp-3 text-xs whitespace-pre-wrap text-muted-foreground" title={trigger.message}>
            {trigger.message}
          </p>
        )}
        {trigger.last_run_at != null && (
          <p className={cn('text-xs text-muted-foreground', failed && 'text-destructive')}>
            Last run {dateFormat.format(trigger.last_run_at)} · {trigger.last_result}
          </p>
        )}
      </div>
      <div className="-mx-1 flex flex-wrap items-center gap-1 border-t pt-2">
        <Button
          variant="ghost"
          size="xs"
          onClick={() => run.mutate(path)}
          disabled={run.isPending}
          title={trigger.kind === 'watch' ? 'Check now and send the result, changed or not' : undefined}
        >
          {trigger.kind === 'watch' ? 'Check now' : 'Run now'}
        </Button>
        <Button
          variant="ghost"
          size="xs"
          onClick={() => update.mutate({ ...path, body: { enabled: !trigger.enabled } })}
          disabled={update.isPending}
        >
          {trigger.enabled ? 'Pause' : 'Resume'}
        </Button>
        {trigger.kind === 'webhook' && (
          <Button
            variant="ghost"
            size="xs"
            onClick={() => {
              if (confirm('Make a new URL? The current one stops working.')) rotate.mutate(path)
            }}
          >
            New URL
          </Button>
        )}
        <Button
          variant="ghost"
          size="xs"
          className="ml-auto text-destructive"
          onClick={() => {
            if (confirm(`Delete the trigger ${trigger.name}?`)) remove.mutate(path)
          }}
        >
          Delete
        </Button>
      </div>
    </div>
  )
}

function NewTriggerForm({
  agentId,
  onCancel,
  onCreated,
}: {
  agentId: string
  onCancel: () => void
  onCreated: (trigger: Trigger, webhookUrl: string | null | undefined) => void
}) {
  const [kind, setKind] = useState<TriggerKind>('schedule')
  const [source, setSource] = useState<WatchSource>('files')
  const kindId = useId()
  const messageId = useId()
  const [watchError, setWatchError] = useState<string | null>(null)
  const create = useMutation({
    ...createTriggerMutation(),
    onSuccess: (result) => onCreated(result.trigger, result.webhook_url),
  })

  return (
    <form
      className="grid gap-4 rounded-lg border p-3"
      onSubmit={(event) => {
        event.preventDefault()
        const data = new FormData(event.currentTarget)
        const text = (name: string) => formText(data, name)
        let watch: Watch | undefined
        if (kind === 'watch') {
          let args: Record<string, unknown> | undefined
          if (source === 'tool') {
            try {
              const parsed: unknown = JSON.parse(text('arguments').trim() || '{}')
              args = z.record(z.string(), z.unknown()).parse(parsed)
            } catch {
              setWatchError('Give the arguments as a JSON object, such as {"folder": "inbox"}.')
              return
            }
          }
          watch = {
            source,
            target: text('target'),
            interval_minutes: Number(text('interval_minutes')),
            fields: text('fields')
              .split(',')
              .map((field) => field.trim())
              .filter(Boolean),
            ...(source === 'tool' ? { connector_id: text('connector_id'), arguments: args } : {}),
          }
        }
        setWatchError(null)
        create.mutate({
          path: { id: agentId },
          body: {
            kind,
            name: text('name'),
            message: text('message'),
            ...(kind === 'schedule' ? { schedule: text('schedule'), timezone: text('timezone') } : {}),
            ...(watch ? { watch } : {}),
          },
        })
      }}
    >
      <div className="grid gap-2">
        <Label htmlFor={kindId}>Kind</Label>
        <select
          id={kindId}
          value={kind}
          onChange={(event) => {
            const picked = zTriggerKind.safeParse(event.target.value)
            if (picked.success) setKind(picked.data)
          }}
          className={selectClass}
        >
          <option value="schedule">Schedule</option>
          <option value="webhook">Webhook</option>
          <option value="watch">When something changes</option>
        </select>
      </div>
      <Field label="Name" name="name" required maxLength={100} placeholder={{ schedule: 'Morning digest', webhook: 'CI results', watch: 'New reports' }[kind]} />
      {kind === 'schedule' && (
        <div className="grid gap-4">
          <div className="grid gap-1">
            <Field label="Schedule (cron)" name="schedule" required placeholder="0 9 * * Mon-Fri" spellCheck={false} />
            <p className="text-xs text-muted-foreground">minute hour day month weekday, weekdays by name</p>
          </div>
          <Field label="Time zone" name="timezone" required defaultValue={localZone} spellCheck={false} />
        </div>
      )}
      {kind === 'watch' && <WatchFields source={source} onSource={setSource} />}
      <div className="grid gap-2">
        <Label htmlFor={messageId}>Message</Label>
        <Textarea
          id={messageId}
          name="message"
          rows={3}
          required={kind === 'schedule'}
          placeholder={
            {
              schedule: 'What the agent should do each time, such as "Summarize yesterday’s commits."',
              webhook: 'Shown before the request body, such as "A CI run finished. Fix it if it failed."',
              watch: 'Shown before what changed, such as "New reports arrived. Summarize them."',
            }[kind]
          }
        />
        {kind === 'webhook' && (
          <p className="text-xs text-muted-foreground">
            Anyone with the URL can message the agent, and the body is untrusted input: think about what this agent
            can do before sharing it.
          </p>
        )}
      </div>
      {watchError && (
        <p role="alert" className="text-sm text-destructive">
          {watchError}
        </p>
      )}
      {create.isError && (
        <p role="alert" className="text-sm text-destructive">
          {problemMessage(create.error)}
        </p>
      )}
      <div className="flex gap-2">
        <Button type="submit" size="sm" disabled={create.isPending}>
          Add trigger
        </Button>
        <Button type="button" variant="ghost" size="sm" onClick={onCancel}>
          Cancel
        </Button>
      </div>
    </form>
  )
}

const selectClass = 'h-8 rounded-lg border border-input bg-transparent px-2 text-sm dark:bg-input/30'

/** What a "when something changes" trigger checks, and how often. */
function WatchFields({ source, onSource }: { source: WatchSource; onSource: (source: WatchSource) => void }) {
  const sourceId = useId()
  const targetId = useId()
  const toolsId = useId()
  const argumentsId = useId()
  const tools = useMutation({ ...checkConnectorMutation() })
  const current = sources.find((s) => s.value === source) ?? sources[0]
  const multiline = source === 'files' || source === 'command'

  return (
    <div className="grid gap-4">
      <div className="grid gap-2">
        <Label htmlFor={sourceId}>Watch</Label>
        <select
          id={sourceId}
          value={source}
          onChange={(event) => {
            const picked = sources.find((s) => s.value === event.target.value)
            if (picked) onSource(picked.value)
          }}
          className={selectClass}
        >
          {sources.map((s) => (
            <option key={s.value} value={s.value}>
              {s.label}
            </option>
          ))}
        </select>
      </div>
      {source === 'tool' && (
        <ConnectorField
          onPick={(id) => tools.mutate({ path: { id } })}
          error={tools.isError ? problemMessage(tools.error) : null}
        />
      )}
      <div className="grid gap-2">
        <Label htmlFor={targetId}>{current.target}</Label>
        {multiline ? (
          <Textarea
            id={targetId}
            name="target"
            rows={2}
            required
            placeholder={current.placeholder}
            spellCheck={false}
            className="font-mono"
          />
        ) : (
          <Input
            id={targetId}
            name="target"
            required
            type={source === 'url' ? 'url' : 'text'}
            placeholder={current.placeholder}
            spellCheck={false}
            className="font-mono"
            list={source === 'tool' ? toolsId : undefined}
          />
        )}
        {source === 'tool' && (
          <datalist id={toolsId}>
            {tools.data?.tools.map((tool) => (
              <option key={tool.name} value={tool.name}>
                {tool.description ?? undefined}
              </option>
            ))}
          </datalist>
        )}
        <TargetHints source={source} />
      </div>
      {source === 'tool' && (
        <div className="grid gap-2">
          <Label htmlFor={argumentsId}>Arguments (JSON)</Label>
          <Textarea id={argumentsId} name="arguments" rows={2} defaultValue="{}" spellCheck={false} className="font-mono" />
        </div>
      )}
      <IntervalField />
      {source !== 'files' && <CompareFields />}
    </div>
  )
}

function ConnectorField({ onPick, error }: { onPick: (connectorId: string) => void; error: string | null }) {
  const id = useId()
  const connectors = useQuery(listConnectorsOptions(useSpacePath()))
  return (
    <div className="grid gap-2">
      <Label htmlFor={id}>Connector</Label>
      <select
        id={id}
        name="connector_id"
        required
        defaultValue=""
        className={selectClass}
        onChange={(event) => event.target.value && onPick(event.target.value)}
      >
        <option value="" disabled>
          {connectors.data?.length === 0 ? 'Add a connector first' : 'Choose a connector'}
        </option>
        {connectors.data?.map((connector) => (
          <option key={connector.id} value={connector.id}>
            {connector.name}
          </option>
        ))}
      </select>
      {error && <p className="text-xs text-destructive">{error}</p>}
    </div>
  )
}

function TargetHints({ source }: { source: WatchSource }) {
  if (source !== 'files' && source !== 'command') return null
  return (
    <>
      {source === 'files' && (
        <p className="text-xs text-muted-foreground">
          Runs when a file is added, removed or modified. Folders are searched all the way down.
        </p>
      )}
      <p className="text-xs text-muted-foreground">Each check wakes the agent's computer if it is asleep.</p>
    </>
  )
}

function IntervalField() {
  const id = useId()
  return (
    <div className="flex items-center gap-2 text-sm">
      <Label htmlFor={id} className="font-normal text-muted-foreground">
        Check every
      </Label>
      <Input id={id} name="interval_minutes" type="number" min={1} max={10080} defaultValue={15} required className="w-20" />
      <span className="text-muted-foreground">minutes</span>
    </div>
  )
}

function CompareFields() {
  return (
    <div className="grid gap-1">
      <Field
        label="Fields to compare (optional)"
        name="fields"
        placeholder="id, modifiedTime"
        spellCheck={false}
        className="font-mono"
      />
      <p className="text-xs text-muted-foreground">
        For JSON results: only changes to these keys count. Leave empty to compare everything.
      </p>
    </div>
  )
}

export function WebhookUrl({ name, url, onDone }: { name: string; url: string; onDone: () => void }) {
  return (
    <div className="grid gap-2 rounded-lg border border-amber-500/40 bg-amber-500/5 p-3 text-sm">
      <p className="font-medium">Webhook URL for {name}</p>
      <p className="text-xs text-muted-foreground">
        Copy it now: it holds a secret and is not shown again. Send a POST with any body (up to 64 KiB).
      </p>
      <code className="overflow-x-auto rounded bg-muted px-2 py-1 text-xs break-all">{url}</code>
      <div className="flex gap-2">
        <Button
          size="sm"
          onClick={() =>
            navigator.clipboard.writeText(url).then(
              () => toast.success('Copied'),
              () => toast.error('Copy failed; select the URL instead'),
            )
          }
        >
          Copy
        </Button>
        <Button size="sm" variant="ghost" onClick={onDone}>
          Done
        </Button>
      </div>
    </div>
  )
}
