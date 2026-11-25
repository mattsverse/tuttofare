import {
  getComputerQueryKey,
  openComputerDesktop,
  problemMessage,
  type ScreenKind,
  wakeComputer,
} from '@tuttofare/api'
import type RFB from '@novnc/novnc'
import { useQuery } from '@tanstack/react-query'
import { ExpandIcon, MousePointerClickIcon, RefreshCwIcon, XIcon } from 'lucide-react'
import { useEffect, useRef, useState } from 'react'
import { Button } from '@/components/ui/button'
import { Sheet, SheetContent, SheetTitle } from '@/components/ui/sheet'
import { queryClient } from '@/lib/query'
import { cn } from '@/lib/utils'

type Connection = { state: 'connecting' } | { state: 'connected' } | { state: 'closed'; reason: string }

/** The screen's WebSocket on this origin; Vite proxies it in development. */
function screenUrl(agentId: string) {
  const scheme = location.protocol === 'https:' ? 'wss' : 'ws'
  return `${scheme}://${location.host}/api/v1/agents/${encodeURIComponent(agentId)}/computer/screen`
}

/** While a provider's own viewer is open, wake the computer this often so it does not sleep. */
const KEEP_AWAKE_MS = 60_000

/**
 * The agent's computer screen. Docker computers stream it over VNC: it opens view-only, and "Take
 * control" sends the person's keyboard and mouse to the computer. boat.dev computers show boat's
 * own desktop viewer.
 */
export function ComputerScreen({
  agentId,
  agentName,
  mode,
  open,
  onOpenChange,
}: {
  agentId: string
  agentName: string
  mode: ScreenKind
  open: boolean
  onOpenChange: (open: boolean) => void
}) {
  const View = mode === 'embed' ? EmbeddedView : ScreenView
  // Bumped to reconnect: a new key mounts a fresh viewer.
  const [attempt, setAttempt] = useState(0)
  return (
    <Sheet open={open} onOpenChange={onOpenChange}>
      <SheetContent
        side="right"
        showCloseButton={false}
        className="w-full gap-0 p-0 data-[side=right]:w-full data-[side=right]:sm:max-w-[min(1280px,92vw)]"
      >
        {open && (
          <View
            key={attempt}
            agentId={agentId}
            agentName={agentName}
            onReconnect={() => setAttempt((value) => value + 1)}
            onClose={() => onOpenChange(false)}
          />
        )}
      </SheetContent>
    </Sheet>
  )
}

function ScreenView({
  agentId,
  agentName,
  onReconnect,
  onClose,
}: {
  agentId: string
  agentName: string
  onReconnect: () => void
  onClose: () => void
}) {
  const frame = useRef<HTMLDivElement>(null)
  const screen = useRef<HTMLDivElement>(null)
  const rfb = useRef<RFB | null>(null)
  const [connection, setConnection] = useState<Connection>({ state: 'connecting' })
  const [control, setControl] = useState(false)

  useEffect(() => {
    const target = screen.current
    if (!target) return undefined
    let cancelled = false
    let connected = false
    // noVNC is large and only needed here.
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
        setControl(false)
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
  }, [agentId])

  useEffect(() => {
    if (!rfb.current) return
    rfb.current.viewOnly = !control
    if (control) rfb.current.focus()
  }, [control])

  return (
    <div className="flex h-full flex-col">
      <div className="flex h-14 shrink-0 items-center gap-2 border-b px-3">
        <div className="min-w-0 flex-1">
          <SheetTitle className="truncate text-sm font-medium">{agentName}’s computer</SheetTitle>
          <p className="text-xs text-muted-foreground">
            {connection.state === 'connecting'
              ? 'Connecting…'
              : connection.state === 'connected'
                ? control
                  ? 'You have control: your keyboard and mouse go to the computer.'
                  : 'Watching. Take control to use the keyboard and mouse.'
                : 'Disconnected'}
          </p>
        </div>
        {connection.state === 'connected' && (
          <Button
            size="sm"
            variant={control ? 'default' : 'outline'}
            onClick={() => setControl((value) => !value)}
            aria-pressed={control}
          >
            <MousePointerClickIcon /> {control ? 'Release control' : 'Take control'}
          </Button>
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
      <div
        ref={frame}
        className={cn(
          'relative min-h-0 flex-1 bg-neutral-950',
          control && 'outline-2 -outline-offset-2 outline-primary',
        )}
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
function EmbeddedView({
  agentId,
  agentName,
  onReconnect,
  onClose,
}: {
  agentId: string
  agentName: string
  onReconnect: () => void
  onClose: () => void
}) {
  const frame = useRef<HTMLDivElement>(null)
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

  useEffect(() => {
    // Opening the desktop wakes the computer.
    if (desktop.isFetched) void queryClient.invalidateQueries({ queryKey: getComputerQueryKey({ path: { id: agentId } }) })
  }, [agentId, desktop.isFetched])

  // The viewer talks to the provider directly, so tell Tuttofare the computer is in use.
  useEffect(() => {
    const timer = setInterval(() => void wakeComputer({ path: { id: agentId } }), KEEP_AWAKE_MS)
    return () => clearInterval(timer)
  }, [agentId])

  return (
    <div className="flex h-full flex-col">
      <div className="flex h-14 shrink-0 items-center gap-2 border-b px-3">
        <div className="min-w-0 flex-1">
          <SheetTitle className="truncate text-sm font-medium">{agentName}’s computer</SheetTitle>
          <p className="text-xs text-muted-foreground">
            {desktop.isPending
              ? 'Connecting…'
              : desktop.isError
                ? 'Disconnected'
                : 'boat.dev desktop. Your keyboard and mouse go to the computer.'}
          </p>
        </div>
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
      <div ref={frame} className="relative min-h-0 flex-1 bg-neutral-950">
        {desktop.data ? (
          // The viewer is on the provider's own origin, so the same-origin policy already keeps it
          // away from this page; a sandbox would only break its requests to its own host.
          // oxlint-disable-next-line react/iframe-missing-sandbox, react-doctor/iframe-missing-sandbox
          <iframe
            src={desktop.data}
            title={`${agentName}’s computer`}
            allow="autoplay; fullscreen; clipboard-read; clipboard-write"
            referrerPolicy="no-referrer"
            className="absolute inset-0 size-full border-0"
          />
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
