import {
  type Channel,
  type ChannelKind,
  type ChatLinkCode,
  createChatLinkCodeMutation,
  deleteAgentChannelMutation,
  listAgentChannelsOptions,
  listAgentChannelsQueryKey,
  listChatAccountsOptions,
  problemMessage,
  setAgentChannelMutation,
  setAgentChatPickMutation,
} from '@tuttofare/api'
import { useMutation, useQuery } from '@tanstack/react-query'
import { useEffect, useState } from 'react'
import { toast } from 'sonner'
import { Field } from '@/components/Field'
import { Button } from '@/components/ui/button'
import { formText } from '@/lib/form'
import { queryClient } from '@/lib/query'
import { cn } from '@/lib/utils'

type Platform = {
  kind: ChannelKind
  label: string
  /** How to get the tokens, in a sentence or two. */
  steps: string
  tokenLabel: string
  tokenPlaceholder: string
  /** Slack's Socket Mode also needs an app-level token. */
  appToken?: { label: string; placeholder: string }
}

const platforms: Platform[] = [
  {
    kind: 'telegram',
    label: 'Telegram',
    steps: 'Message @BotFather on Telegram, send /newbot, and paste the token it gives you.',
    tokenLabel: 'Bot token',
    tokenPlaceholder: '123456789:AA…',
  },
  {
    kind: 'discord',
    label: 'Discord',
    steps:
      'Create an application in the Discord Developer Portal, open Bot, reset the token and paste it here. People who share a server with the bot can message it; add it to one with the link that appears.',
    tokenLabel: 'Bot token',
    tokenPlaceholder: 'MTA…',
  },
  {
    kind: 'slack',
    label: 'Slack',
    steps:
      'Create a Slack app, turn on Socket Mode and App Home → Messages tab, subscribe to the message.im bot event, add the chat:write and im:history scopes and install it. Paste the bot token and an app-level token with connections:write.',
    tokenLabel: 'Bot token',
    tokenPlaceholder: 'xoxb-…',
    appToken: { label: 'App-level token', placeholder: 'xapp-…' },
  },
]

const stateLabels: Record<Channel['state'], string> = {
  connecting: 'Connecting…',
  connected: 'Connected',
  error: 'Not connected',
}

/** The agent's own bots on chat apps, and whether it may answer the signed-in person there. */
export function AgentChannels({ agentId }: { agentId: string }) {
  const path = { path: { id: agentId } }
  const channels = useQuery({
    ...listAgentChannelsOptions(path),
    // Bots connect in the background and can drop later: look often until each is connected,
    // then now and then.
    refetchInterval: (query) => {
      const bots = query.state.data?.channels ?? []
      if (bots.length === 0) return false
      return bots.some((channel) => channel.state !== 'connected') ? 3000 : 30_000
    },
  })
  const accounts = useQuery(listChatAccountsOptions())
  const pick = useMutation({
    ...setAgentChatPickMutation(),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: listAgentChannelsQueryKey(path) }),
    onError: (error) => toast.error(problemMessage(error)),
  })
  if (!channels.data) return null
  const picked = pick.isPending ? pick.variables.body.picked : channels.data.picked
  const configured = new Map(channels.data.channels.map((channel) => [channel.kind, channel]))

  return (
    <div className="grid gap-3">
      <h3 className="text-sm font-medium text-muted-foreground">Chat apps</h3>
      <p className="text-xs text-muted-foreground">
        Give the agent its own bot to talk to it from Telegram, Discord or Slack. It only answers people who linked
        their account and picked it.
      </p>
      {configured.size > 0 && (
        <label className="flex items-start gap-2 rounded-md px-1 py-1 text-sm hover:bg-muted/50">
          <input
            type="checkbox"
            className="mt-1"
            checked={picked}
            disabled={pick.isPending}
            onChange={(event) => pick.mutate({ ...path, body: { picked: event.target.checked } })}
          />
          <span>Talk to me there</span>
        </label>
      )}
      <ul className="grid gap-2">
        {platforms.map((platform) => (
          <li key={platform.kind}>
            <PlatformRow
              agentId={agentId}
              platform={platform}
              channel={configured.get(platform.kind)}
              linkedAs={accounts.data?.find((account) => account.kind === platform.kind)?.display_name}
            />
          </li>
        ))}
      </ul>
    </div>
  )
}

function PlatformRow({
  agentId,
  platform,
  channel,
  linkedAs,
}: {
  agentId: string
  platform: Platform
  channel: Channel | undefined
  linkedAs: string | undefined
}) {
  const [editing, setEditing] = useState(false)
  const path = { path: { id: agentId, kind: platform.kind } }
  const refresh = () => queryClient.invalidateQueries({ queryKey: listAgentChannelsQueryKey({ path: { id: agentId } }) })
  const remove = useMutation({
    ...deleteAgentChannelMutation(),
    onSuccess: refresh,
    onError: (error) => toast.error(problemMessage(error)),
  })

  return (
    <div className="grid gap-2 rounded-md border p-3 text-sm">
      <div className="flex items-center justify-between gap-2">
        <div className="min-w-0">
          <p className="font-medium">{platform.label}</p>
          {channel && (
            <p className="truncate text-xs text-muted-foreground">
              {channel.bot_url ? (
                <a href={channel.bot_url} target="_blank" rel="noreferrer" className="underline underline-offset-2">
                  {channel.bot_name}
                </a>
              ) : (
                channel.bot_name
              )}
              {' · '}
              <span
                className={cn(
                  channel.state === 'connected' && 'text-emerald-700 dark:text-emerald-400',
                  channel.state === 'error' && 'text-destructive',
                )}
              >
                {stateLabels[channel.state]}
              </span>
            </p>
          )}
        </div>
        <div className="flex shrink-0 gap-1">
          {!editing && (
            <Button variant="ghost" size="xs" onClick={() => setEditing(true)}>
              {channel ? 'Change token' : 'Set up'}
            </Button>
          )}
          {channel && !editing && (
            <Button
              variant="ghost"
              size="xs"
              disabled={remove.isPending}
              onClick={() => remove.mutate(path)}
            >
              Remove
            </Button>
          )}
        </div>
      </div>
      {channel?.error && <p className="text-xs text-destructive">{channel.error}</p>}
      {editing && (
        <TokenForm
          agentId={agentId}
          platform={platform}
          onDone={() => {
            setEditing(false)
            void refresh()
          }}
          onCancel={() => setEditing(false)}
        />
      )}
      {channel && !editing && <LinkAccount agentId={agentId} platform={platform} channel={channel} linkedAs={linkedAs} />}
    </div>
  )
}

function TokenForm({
  agentId,
  platform,
  onDone,
  onCancel,
}: {
  agentId: string
  platform: Platform
  onDone: () => void
  onCancel: () => void
}) {
  const save = useMutation({
    ...setAgentChannelMutation(),
    onSuccess: (channel) => {
      toast.success(`${platform.label}: ${channel.bot_name} is set up.`)
      onDone()
    },
    onError: (error) => toast.error(problemMessage(error)),
  })

  return (
    <form
      className="grid gap-3"
      onSubmit={(event) => {
        event.preventDefault()
        const data = new FormData(event.currentTarget)
        const appToken = formText(data, 'app_token')
        save.mutate({
          path: { id: agentId, kind: platform.kind },
          body: { token: formText(data, 'token'), app_token: appToken || undefined },
        })
      }}
    >
      <p className="text-xs text-muted-foreground">{platform.steps}</p>
      <Field
        label={platform.tokenLabel}
        name="token"
        type="password"
        autoComplete="off"
        placeholder={platform.tokenPlaceholder}
        required
      />
      {platform.appToken && (
        <Field
          label={platform.appToken.label}
          name="app_token"
          type="password"
          autoComplete="off"
          placeholder={platform.appToken.placeholder}
          required
        />
      )}
      <div className="flex gap-2">
        <Button type="submit" size="sm" disabled={save.isPending}>
          {save.isPending ? 'Checking…' : 'Save'}
        </Button>
        <Button type="button" variant="ghost" size="sm" onClick={onCancel}>
          Cancel
        </Button>
      </div>
    </form>
  )
}

/** Links the person's own account on the platform: a one-time code they send this bot. */
function LinkAccount({
  agentId,
  platform,
  channel,
  linkedAs,
}: {
  agentId: string
  platform: Platform
  channel: Channel
  linkedAs: string | undefined
}) {
  const [code, setCode] = useState<ChatLinkCode | null>(null)
  // Linking through the bot also picks its agent on the server: show that here.
  useEffect(() => {
    if (code !== null && linkedAs !== undefined) {
      void queryClient.invalidateQueries({ queryKey: listAgentChannelsQueryKey({ path: { id: agentId } }) })
    }
  }, [agentId, code, linkedAs])
  // While a code is out, watch for the bot to report the link.
  useQuery({
    ...listChatAccountsOptions(),
    enabled: code !== null && linkedAs === undefined,
    refetchInterval: 3000,
  })
  const create = useMutation({
    ...createChatLinkCodeMutation(),
    onSuccess: setCode,
    onError: (error) => toast.error(problemMessage(error)),
  })

  if (linkedAs !== undefined) {
    return <p className="text-xs text-muted-foreground">Your {platform.label} account: {linkedAs}</p>
  }
  return (
    <div className="grid gap-2">
      <Button
        variant="outline"
        size="xs"
        className="justify-self-start"
        disabled={create.isPending}
        onClick={() => create.mutate({})}
      >
        Link my {platform.label} account
      </Button>
      {code && platform.kind === 'telegram' && channel.bot_url && (
        <p className="text-xs text-muted-foreground">
          {/* Telegram's deep link sends `/start <code>` when the person presses Start. */}
          <a
            href={`${channel.bot_url}?start=${code.code.replace('-', '')}`}
            target="_blank"
            rel="noreferrer"
            className="font-medium text-foreground underline underline-offset-2"
          >
            Open {channel.bot_name}
          </a>{' '}
          and press Start within 10 minutes.
        </p>
      )}
      {code && platform.kind !== 'telegram' && (
        <p className="text-xs text-muted-foreground">
          Send <span className="font-mono text-foreground">link {code.code}</span> to {channel.bot_name} in a direct
          message within 10 minutes.
        </p>
      )}
    </div>
  )
}
