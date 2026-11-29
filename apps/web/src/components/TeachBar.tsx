import {
  type ComputerControl,
  getAgentQueryKey,
  pauseTeachMutation,
  problemMessage,
  startTeach,
  stopTeach,
  stopTeachMutation,
  type TeachAvailability,
  type TeachSession,
  typeProtectedMutation,
} from '@tuttofare/api'
import { useMutation } from '@tanstack/react-query'
import { GraduationCapIcon, KeyRoundIcon, PauseIcon, PlayIcon, SendIcon, Trash2Icon } from 'lucide-react'
import { useEffect, useId, useRef, useState } from 'react'
import { toast } from 'sonner'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { queryClient } from '@/lib/query'

const failed = (error: unknown) => toast.error(problemMessage(error))

function recordingState(recording: TeachSession) {
  if (recording.starting) return 'Starting…'
  if (recording.stopping) return 'Stopping'
  return recording.paused ? 'Paused' : 'Recording'
}

/** The Teach button for the screen's header: it opens the bar below, where recording starts. */
export function TeachButton({
  teach,
  onClick,
}: {
  teach: TeachAvailability | undefined
  onClick: () => void
}) {
  if (!teach) return null
  return (
    <Button
      size="sm"
      variant="outline"
      disabled={!teach.available}
      title={teach.available ? 'Show the agent how to do a task, for it to learn as a skill' : (teach.reason ?? undefined)}
      onClick={onClick}
    >
      <GraduationCapIcon /> Teach
    </Button>
  )
}

/**
 * Teach, under the screen's header: first what the task achieves, then, while recording, Pause,
 * typing that stays out of the recording, and Stop. Stopping sends the recording to the agent, which
 * answers with a draft skill in the chat; Discard, or handing the screen back, throws it away.
 */
export function TeachBar({
  agentId,
  agentName,
  holder,
  onCancel,
}: {
  agentId: string
  agentName: string
  /** Control of the screen, the person's own: its `teach` is the recording under way. */
  holder: ComputerControl | null | undefined
  onCancel: () => void
}) {
  const path = { path: { id: agentId } }
  const refresh = () => void queryClient.invalidateQueries({ queryKey: getAgentQueryKey(path) })
  // Whether this bar is still on screen: a start that lands after the screen closed is thrown away
  // at once, recording and control both, as nobody is there to stop it.
  const open = useRef(true)
  useEffect(() => {
    open.current = true
    return () => {
      open.current = false
    }
  }, [])
  const start = useMutation({
    mutationFn: async (outcome: string) => {
      const control = (await startTeach({ ...path, body: { outcome }, throwOnError: true })).data
      // Only this session: the person may have started another meanwhile.
      if (!open.current) await stopTeach({ ...path, body: { discard: true, session: control.teach?.id ?? null } })
      return control
    },
    onSuccess: refresh,
    onError: failed,
  })
  const pause = useMutation({ ...pauseTeachMutation(), onSuccess: refresh, onError: failed })
  const type = useMutation({ ...typeProtectedMutation(), onError: failed })
  const stop = useMutation({
    ...stopTeachMutation(),
    onSuccess: (_data, variables) => {
      refresh()
      onCancel()
      if (!variables.body.discard) toast.success(`Sent to ${agentName}. It will propose a skill in the chat.`)
    },
    onError: (error) => {
      refresh()
      failed(error)
    },
  })
  const [outcome, setOutcome] = useState('')
  const [secret, setSecret] = useState('')
  const outcomeId = useId()
  const secretId = useId()
  const recording = holder?.teach

  if (!recording) {
    return (
      <form
        className="flex flex-wrap items-center gap-2 border-b bg-muted/40 px-3 py-2"
        onSubmit={(event) => {
          event.preventDefault()
          start.mutate(outcome.trim())
        }}
      >
        <label htmlFor={outcomeId} className="text-sm font-medium">
          What will you show?
        </label>
        <Input
          id={outcomeId}
          autoFocus
          required
          maxLength={500}
          value={outcome}
          onChange={(event) => setOutcome(event.target.value)}
          placeholder="File this week’s receipts as an expense report"
          className="h-8 min-w-48 flex-1"
        />
        <Button type="submit" size="sm" disabled={!outcome.trim() || start.isPending}>
          Start recording
        </Button>
        <Button type="button" size="sm" variant="ghost" onClick={onCancel}>
          Cancel
        </Button>
        <p className="basis-full text-xs text-muted-foreground">
          The screen, your clicks and your keys are recorded until you stop. Password fields are left out; type other
          secrets with “Type unrecorded”. Show the task in the agent’s browser: typing anywhere else counts as a secret
          and ends the frames.
        </p>
      </form>
    )
  }

  // A stop from another tab counts too: the session is ending. While the recorder starts nothing
  // can be done yet.
  const busy = stop.isPending || recording.stopping || recording.starting
  return (
    <div className="flex flex-wrap items-center gap-2 border-b bg-red-500/5 px-3 py-2">
      <span className="flex min-w-0 flex-1 items-center gap-2 text-sm">
        <span
          aria-hidden
          className={recording.paused || recording.stopping || recording.starting ? 'size-2.5 shrink-0 rounded-full bg-muted-foreground' : 'size-2.5 shrink-0 animate-pulse rounded-full bg-red-500'}
        />
        <span className="font-medium">{recordingState(recording)}</span>
        <span className="truncate text-muted-foreground" title={recording.outcome}>
          {recording.outcome}
        </span>
      </span>
      <Button
        size="sm"
        variant="outline"
        disabled={busy || pause.isPending}
        onClick={() => pause.mutate({ ...path, body: { paused: !recording.paused, session: recording.id } })}
      >
        {recording.paused ? <PlayIcon /> : <PauseIcon />} {recording.paused ? 'Resume' : 'Pause'}
      </Button>
      <form
        className="flex items-center gap-1"
        onSubmit={(event) => {
          event.preventDefault()
          if (!secret) return
          type.mutate({ ...path, body: { text: secret, session: recording.id } }, { onSuccess: () => setSecret('') })
        }}
      >
        <label htmlFor={secretId} className="sr-only">
          Text to type without recording it
        </label>
        <Input
          id={secretId}
          type="password"
          autoComplete="off"
          value={secret}
          onChange={(event) => setSecret(event.target.value)}
          placeholder="Secret to type"
          className="h-8 w-32 sm:w-40"
        />
        <Button type="submit" size="sm" variant="outline" disabled={!secret || type.isPending || busy} title="Types it where the focus is on the screen, unrecorded">
          <KeyRoundIcon /> Type unrecorded
        </Button>
      </form>
      <Button size="sm" disabled={busy} onClick={() => stop.mutate({ ...path, body: { session: recording.id } })}>
        <SendIcon /> {busy ? 'Sending…' : 'Stop and send'}
      </Button>
      <Button
        size="sm"
        variant="ghost"
        disabled={busy}
        onClick={() => stop.mutate({ ...path, body: { discard: true, session: recording.id } })}
        aria-label="Discard the recording"
        title="Discard the recording"
      >
        <Trash2Icon />
      </Button>
    </div>
  )
}
