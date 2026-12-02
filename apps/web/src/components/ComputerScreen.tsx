import {
  type ComputerControl,
  getAgentQueryKey,
  getComputerQueryKey,
  openComputerDesktop,
  problemMessage,
  releaseComputerControl,
  type ScreenKind,
  type TeachAvailability,
  takeComputerControl,
  wakeComputer,
} from '@tuttofare/api'
import type RFB from '@novnc/novnc'
import { useMutation, useQuery } from '@tanstack/react-query'
import { ExpandIcon, HandIcon, MousePointerClickIcon, RefreshCwIcon, XIcon } from 'lucide-react'
import { type RefObject, useEffect, useRef, useState } from 'react'
import { toast } from 'sonner'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Sheet, SheetContent, SheetTitle } from '@/components/ui/sheet'
import { TeachBar, TeachButton } from '@/components/TeachBar'
import { queryClient } from '@/lib/query'
import { useCurrentUser } from '@/lib/session'
import { cn } from '@/lib/utils'

type Connection = { state: 'connecting' } | { state: 'connected' } | { state: 'closed'; reason: string }

/** The screen's WebSocket on this origin; Vite proxies it in development. */
function screenUrl(agentId: string) {
  const scheme = location.protocol === 'https:' ? 'wss' : 'ws'
  return `${scheme}://${location.host}/api/v1/agents/${encodeURIComponent(agentId)}/computer/screen`
}

/** While a provider's own viewer is open, wake the computer this often so it does not sleep. */
const KEEP_AWAKE_MS = 60_000
/** Control ends unless renewed within a minute; renew well within it. */
const RENEW_MS = 20_000

export interface ComputerScreenProps {
  agentId: string
  agentName: string
  mode: ScreenKind
  /** Who has control now (`status.control`). */
  control: ComputerControl | null | undefined
  /** The agent asked for a person to take over, so handing back can carry a note. */
  takeoverPending: boolean
  open: boolean
  /** Take control as soon as the screen shows, as when answering the agent's request. */
  takeOnOpen: boolean
  /** Whether the person can teach the agent here (`computer.teach`). */
  teach: TeachAvailability | undefined
  onOpenChange: (open: boolean) => void
}

/**
 * The agent's computer screen. It opens view-only; "Take control" gives the person the keyboard and
 * mouse until they hand it back. Docker computers stream the screen
 * over VNC, and the server drops input from anyone without control. boat.dev computers show boat's
 * own viewer, which this page covers until the person takes control.
 */
export function ComputerScreen({ open, onOpenChange, ...props }: ComputerScreenProps) {
  const View = props.mode === 'embed' ? EmbeddedView : ScreenView
  // Bumped to reconnect: a new key mounts a fresh viewer.
  const [attempt, setAttempt] = useState(0)
  const me = useCurrentUser()
  const mine = props.control != null && props.control.user_id === me?.id
  const close = (next: boolean) => {
    if (!next && mine && props.control?.teach && !confirm('Close the screen and discard the recording?')) return
    // Closing the screen hands control back, so the agent does not wait for the lease to run out.
    if (!next && mine) void releaseComputerControl({ path: { id: props.agentId }, body: {} })
    onOpenChange(next)
  }
  return (
    <Sheet open={open} onOpenChange={close}>
      <SheetContent
        side="right"
        showCloseButton={false}
        className="w-full gap-0 p-0 data-[side=right]:w-full data-[side=right]:sm:max-w-[min(1280px,92vw)]"
      >
        {open && (
          <View
            key={attempt}
            {...props}
            onReconnect={() => setAttempt((value) => value + 1)}
            onClose={() => close(false)}
          />
        )}
      </SheetContent>
    </Sheet>
  )
}

type ViewProps = Omit<ComputerScreenProps, 'open' | 'onOpenChange'> & {
  onReconnect: () => void
  onClose: () => void
}

/** Control of the screen for this person: whether they have it, who else does, and the actions. */
/** `viewer` is a provider's own viewer in a frame, once it is on the page; `null` over VNC. */
function useScreenControl(agentId: string, control: ComputerControl | null | undefined, viewer: HTMLIFrameElement | null) {
  const me = useCurrentUser()
  const mine = control != null && control.user_id === me?.id
  const other = control != null && !mine ? control : null
  const path = { path: { id: agentId } }
  // The agent's status says who has control; its stream would bring the change a moment later.
  const refresh = () => void queryClient.invalidateQueries({ queryKey: getAgentQueryKey(path) })
  // Whether this screen is still open: control taken after it closed is handed straight back.
  const open = useRef(true)
  useEffect(() => {
    open.current = true
    return () => {
      open.current = false
    }
  }, [])
  const take = useMutation({
    mutationFn: async () => (await takeComputerControl({ ...path, body: { active: true }, throwOnError: true })).data,
    onSuccess: () => {
      if (!open.current) void releaseComputerControl({ path: { id: agentId }, body: {} })
      refresh()
    },
    onError: (error) => toast.error(problemMessage(error)),
  })
  const release = useMutation({
    mutationFn: async (note: string) => {
      await releaseComputerControl({ ...path, body: { note: note.trim() || null }, throwOnError: true })
    },
    onSuccess: refresh,
    onError: (error) => toast.error(problemMessage(error)),
  })

  // Keep control while it is ours. Over VNC the server sees input itself. A provider's viewer in a
  // frame hides its input from this page, so it counts as used when the pointer enters it or it
  // gets the focus, which a person at work does now and then and a page left alone does not.
  const used = useRef(false)
  useEffect(() => {
    if (!mine || !viewer) return undefined
    const mark = () => {
      used.current = true
    }
    const blur = () => {
      if (document.activeElement === viewer) mark()
    }
    viewer.addEventListener('mouseenter', mark)
    window.addEventListener('blur', blur)
    return () => {
      viewer.removeEventListener('mouseenter', mark)
      window.removeEventListener('blur', blur)
    }
  }, [viewer, mine])
  useEffect(() => {
    if (!mine) return undefined
    const timer = setInterval(() => {
      const active = used.current && document.visibilityState === 'visible'
      used.current = false
      // A renewal never takes control again: after a handback or a lapse it is refused.
      void takeComputerControl({ path: { id: agentId }, body: { active, renew: true } })
    }, RENEW_MS)
    return () => clearInterval(timer)
  }, [agentId, mine])

  return { mine, other, take, release }
}

function ControlActions({
  control,
  takeoverPending,
}: {
  control: ReturnType<typeof useScreenControl>
  takeoverPending: boolean
}) {
  const [note, setNote] = useState('')
  if (control.other) {
    return (
      <Button size="sm" variant="outline" disabled>
        <HandIcon /> {control.other.user_name} has control
      </Button>
    )
  }
  if (!control.mine) {
    return (
      <Button size="sm" variant="outline" disabled={control.take.isPending} onClick={() => control.take.mutate()}>
        <MousePointerClickIcon /> Take control
      </Button>
    )
  }
  return (
    <form
      className="flex items-center gap-2"
      onSubmit={(event) => {
        event.preventDefault()
        control.release.mutate(note, { onSuccess: () => setNote('') })
      }}
    >
      {takeoverPending && (
        <Input
          value={note}
          onChange={(event) => setNote(event.target.value)}
          placeholder="Note for the agent"
          aria-label="Note for the agent"
          className="h-8 w-36 sm:w-56"
        />
      )}
      <Button type="submit" size="sm" disabled={control.release.isPending}>
        <HandIcon /> Hand back
      </Button>
    </form>
  )
}

function controlStatus(control: ReturnType<typeof useScreenControl>) {
  if (control.other?.teach) return `${control.other.user_name} is showing the agent a task. You are watching.`
  if (control.mine) return 'You have control: your keyboard and mouse go to the computer, and the agent waits.'
  if (control.other) return `${control.other.user_name} has control. You are watching.`
  return 'Watching. Take control to use the keyboard and mouse.'
}

/**
 * Whether this person's keyboard and mouse reach the screen: they have control and it is shown.
 * While a Teach recording starts, the screen stays view-only: what is done before it records would
 * be lost.
 */
function takesInput(control: ReturnType<typeof useScreenControl>, connection: Connection, holder: ComputerControl | null | undefined) {
  return control.mine && connection.state === 'connected' && holder?.teach?.starting !== true
}

function screenStatus(connection: Connection, control: ReturnType<typeof useScreenControl>) {
  if (connection.state === 'connecting') return 'Connecting…'
  return connection.state === 'connected' ? controlStatus(control) : 'Disconnected'
}

/** Takes control once, when the screen first shows, if asked to and nobody has it. */
function useTakeOnOpen(take: boolean, ready: boolean, control: ReturnType<typeof useScreenControl>) {
  const done = useRef(false)
  useEffect(() => {
    if (!take || !ready || done.current) return
    done.current = true
    if (!control.mine && !control.other) control.take.mutate()
  }, [take, ready, control])
}

/**
 * Shows the screen of `agentId`'s computer in `target`, keeping the viewer in `rfb`, and returns what
 * closes it. noVNC is large and only needed here, so it loads on first use: outside the component,
 * since the React Compiler can't compile one that calls `import()`.
 */
function openScreen(
  target: HTMLElement,
  agentId: string,
  rfb: RefObject<RFB | null>,
  setConnection: (connection: Connection) => void,
): () => void {
  let cancelled = false
  let connected = false
  void import('@novnc/novnc').then(({ default: NoVnc }) => {
    if (cancelled) return
    const client = new NoVnc(target, screenUrl(agentId), { wsProtocols: ['binary'] })
    client.scaleViewport = true
    client.background = 'transparent'
    client.viewOnly = true
    client.addEventListener('connect', () => {
      connected = true
      setConnection({ state: 'connected' })
      // Opening the screen wakes the computer.
      void queryClient.invalidateQueries({ queryKey: getComputerQueryKey({ path: { id: agentId } }) })
    })
    client.addEventListener('disconnect', () => {
      rfb.current = null
      setConnection({
        state: 'closed',
        reason: connected
          ? 'The screen closed. The computer may have gone to sleep.'
          : 'Could not open the screen. Only computers made from the tuttofare-desktop image have one, and waking a new one can take a few minutes the first time.',
      })
      void queryClient.invalidateQueries({ queryKey: getComputerQueryKey({ path: { id: agentId } }) })
    })
    rfb.current = client
  }).catch(() => {
    // The viewer's chunk failed to load, for example after a deploy replaced it.
    if (!cancelled) setConnection({ state: 'closed', reason: 'Could not load the screen viewer. Reload the page.' })
  })
  return () => {
    cancelled = true
    rfb.current?.disconnect()
    rfb.current = null
  }
}

function ScreenView({ agentId, agentName, control: holder, takeoverPending, takeOnOpen, teach, onReconnect, onClose }: ViewProps) {
  const frame = useRef<HTMLDivElement>(null)
  // The Teach bar: asking for the outcome, then the recording (`holder.teach`).
  const [teachOpen, setTeachOpen] = useState(false)
  const screen = useRef<HTMLDivElement>(null)
  const rfb = useRef<RFB | null>(null)
  const [connection, setConnection] = useState<Connection>({ state: 'connecting' })
  const control = useScreenControl(agentId, holder, null)
  useTakeOnOpen(takeOnOpen, connection.state === 'connected', control)

  useEffect(() => {
    const target = screen.current
    return target ? openScreen(target, agentId, rfb, setConnection) : undefined
  }, [agentId])

  // The server drops input from anyone without control; the viewer stops sending it too.
  const mine = takesInput(control, connection, holder)
  const recording = control.mine && holder?.teach != null
  useEffect(() => {
    if (!rfb.current) return
    rfb.current.viewOnly = !mine
    if (mine) rfb.current.focus()
  }, [mine])

  return (
    <div className="flex h-full flex-col">
      <div className="flex h-14 shrink-0 items-center gap-2 border-b px-3">
        <div className="min-w-0 flex-1">
          <SheetTitle className="truncate text-sm font-medium">{agentName}’s computer</SheetTitle>
          <p className="truncate text-xs text-muted-foreground">{screenStatus(connection, control)}</p>
        </div>
        {connection.state === 'connected' && !recording && (
          <>
            {!teachOpen && !control.other && <TeachButton teach={teach} onClick={() => setTeachOpen(true)} />}
            <ControlActions control={control} takeoverPending={takeoverPending} />
          </>
        )}
        {connection.state === 'closed' && (
          <Button size="sm" variant="outline" onClick={onReconnect}>
            <RefreshCwIcon /> Reconnect
          </Button>
        )}
        <Button
          variant="ghost"
          size="icon-sm"
          aria-label="Full screen"
          title="Full screen"
          disabled={connection.state !== 'connected'}
          onClick={() => void frame.current?.requestFullscreen()}
        >
          <ExpandIcon />
        </Button>
        <Button variant="ghost" size="icon-sm" onClick={onClose} aria-label="Close screen">
          <XIcon />
        </Button>
      </div>
      {connection.state === 'connected' && (teachOpen || recording) && (
        <TeachBar agentId={agentId} agentName={agentName} holder={control.mine ? holder : null} onCancel={() => setTeachOpen(false)} />
      )}
      <div
        ref={frame}
        className={cn('relative min-h-0 flex-1 bg-neutral-950', mine && 'outline-2 -outline-offset-2 outline-primary')}
      >
        <div ref={screen} className="absolute inset-0" />
        {connection.state !== 'connected' && (
          <div className="absolute inset-0 grid place-items-center p-6 text-center text-sm text-neutral-300">
            {connection.state === 'connecting' ? 'Waking the computer…' : connection.reason}
          </div>
        )}
      </div>
    </div>
  )
}

/** The provider's own viewer in a frame, at a short-lived URL the server asks for on each open. */
function EmbeddedView({ agentId, agentName, control: holder, takeoverPending, takeOnOpen, onReconnect, onClose }: ViewProps) {
  const frame = useRef<HTMLDivElement>(null)
  // State rather than a ref: the frame appears only once its URL arrives, and control follows it.
  const [viewer, setViewer] = useState<HTMLIFrameElement | null>(null)
  const control = useScreenControl(agentId, holder, viewer)
  // The URL carries a token that works once: never cache or refetch it.
  const desktop = useQuery({
    queryKey: ['computer-desktop', agentId],
    queryFn: async () => (await openComputerDesktop({ path: { id: agentId }, throwOnError: true })).data.url,
    gcTime: 0,
    staleTime: Infinity,
    retry: false,
    refetchOnWindowFocus: false,
    refetchOnReconnect: false,
  })
  useTakeOnOpen(takeOnOpen, desktop.data != null, control)

  useEffect(() => {
    // Opening the desktop wakes the computer.
    if (desktop.isFetched) void queryClient.invalidateQueries({ queryKey: getComputerQueryKey({ path: { id: agentId } }) })
  }, [agentId, desktop.isFetched])

  // The viewer talks to the provider directly, so tell Tuttofare the computer is in use.
  useEffect(() => {
    const timer = setInterval(() => void wakeComputer({ path: { id: agentId } }), KEEP_AWAKE_MS)
    return () => clearInterval(timer)
  }, [agentId])

  // Without control, keystrokes must not keep reaching the viewer.
  const { mine } = control
  useEffect(() => {
    if (!mine && viewer && document.activeElement === viewer) viewer.blur()
    if (mine) viewer?.focus()
  }, [mine, viewer])

  return (
    <div className="flex h-full flex-col">
      <div className="flex h-14 shrink-0 items-center gap-2 border-b px-3">
        <div className="min-w-0 flex-1">
          <SheetTitle className="truncate text-sm font-medium">{agentName}’s computer</SheetTitle>
          <p className="truncate text-xs text-muted-foreground">
            {desktop.isPending ? 'Connecting…' : desktop.isError ? 'Disconnected' : controlStatus(control)}
          </p>
        </div>
        {desktop.data && <ControlActions control={control} takeoverPending={takeoverPending} />}
        {!desktop.isPending && (
          <Button size="sm" variant="outline" onClick={onReconnect}>
            <RefreshCwIcon /> Reconnect
          </Button>
        )}
        <Button
          variant="ghost"
          size="icon-sm"
          aria-label="Full screen"
          title="Full screen"
          disabled={!desktop.data}
          onClick={() => void frame.current?.requestFullscreen()}
        >
          <ExpandIcon />
        </Button>
        <Button variant="ghost" size="icon-sm" onClick={onClose} aria-label="Close screen">
          <XIcon />
        </Button>
      </div>
      <div ref={frame} className={cn('relative min-h-0 flex-1 bg-neutral-950', mine && 'outline-2 -outline-offset-2 outline-primary')}>
        {desktop.data ? (
          <>
            {/* The viewer is on the provider's own origin, so the same-origin policy already keeps it
                away from this page; a sandbox would only break its requests to its own host. */}
            {/* oxlint-disable-next-line react/iframe-missing-sandbox, react-doctor/iframe-missing-sandbox */}
            <iframe
              ref={setViewer}
              src={desktop.data}
              title={`${agentName}’s computer`}
              allow="autoplay; fullscreen; clipboard-read; clipboard-write"
              referrerPolicy="no-referrer"
              tabIndex={mine ? 0 : -1}
              className="absolute inset-0 size-full border-0"
            />
            {/* boat's viewer has no view-only mode: this cover keeps clicks and keys away from it
                until the person takes control. It guards against slips, not against members. */}
            {!mine && <div aria-hidden className="absolute inset-0 cursor-not-allowed" />}
          </>
        ) : (
          <div className="absolute inset-0 grid place-items-center p-6 text-center text-sm text-neutral-300">
            {desktop.isError
              ? problemMessage(desktop.error)
              : 'Waking the computer… A new one can take a minute the first time.'}
          </div>
        )}
      </div>
    </div>
  )
}
