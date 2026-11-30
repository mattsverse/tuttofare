import {
  type Agent,
  type Approval,
  type ApprovalField,
  approveApprovalMutation,
  listApprovalsOptions,
  listApprovalsQueryKey,
  listTriggersQueryKey,
  problemMessage,
  rejectApprovalMutation,
} from '@tuttofare/api'
import { useMutation, useQuery } from '@tanstack/react-query'
import { ShieldQuestionIcon } from 'lucide-react'
import { useId, useState } from 'react'
import { toast } from 'sonner'
import { WebhookUrl } from '@/components/Triggers'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Label } from '@/components/ui/label'
import { queryClient } from '@/lib/query'
import { useIsSpaceOwner } from '@/lib/space'
import { cn } from '@/lib/utils'

interface RevealedUrl {
  /** The approval that made the webhook. */
  id: string
  agentId: string
  name: string
  url: string
}

/**
 * New webhooks' URLs, from approving them. Each holds its secret and is only returned once, to
 * whoever approved it, so it stays until its own Done: kept by the chat, above the views it
 * switches between (empty or not), so starting the agent does not lose one.
 */
export type RevealedUrls = [RevealedUrl[], React.Dispatch<React.SetStateAction<RevealedUrl[]>>]

export function useRevealedUrls(): RevealedUrls {
  return useState<RevealedUrl[]>([])
}

/**
 * Changes the agent asked to make, such as a new schedule, waiting for an owner of the space to
 * approve or reject them. Nothing is saved until then, and the agent is told the decision.
 */
export function AgentApprovals({ agent, revealed }: { agent: Agent; revealed: RevealedUrls }) {
  const path = { path: { space_id: agent.space_id } }
  // The agent asks while it works and the request waits however long it takes, so look often.
  const approvals = useQuery({ ...listApprovalsOptions(path), refetchInterval: 5_000 })
  const [urls, setUrls] = revealed
  const mine = approvals.data?.filter((approval) => approval.agent_id === agent.id) ?? []
  const refresh = () => {
    void queryClient.invalidateQueries({ queryKey: listApprovalsQueryKey(path) })
    void queryClient.invalidateQueries({ queryKey: listTriggersQueryKey({ path: { id: agent.id } }) })
  }
  return (
    <>
      {mine.map((approval) => (
        <ApprovalCard
          key={approval.id}
          agent={agent}
          approval={approval}
          onDecided={refresh}
          onWebhookUrl={(url) =>
            setUrls((current) => [...current, { id: approval.id, agentId: agent.id, name: nameOf(approval), url }])
          }
        />
      ))}
      {urls
        .filter(({ agentId }) => agentId === agent.id)
        .map(({ id, name, url }) => (
          <WebhookUrl
            key={id}
            name={name}
            url={url}
            onDone={() => setUrls((current) => current.filter((other) => other.id !== id))}
          />
        ))}
    </>
  )
}

/** The name the request shows, for the webhook URL's heading. */
function nameOf(approval: Approval) {
  const name = approval.fields.find((field) => field.label === 'Name')
  return name?.after ?? name?.before ?? 'the new webhook'
}

function ApprovalCard({
  agent,
  approval,
  onDecided,
  onWebhookUrl,
}: {
  agent: Agent
  approval: Approval
  onDecided: () => void
  onWebhookUrl: (url: string) => void
}) {
  const owner = useIsSpaceOwner()
  const reasonId = useId()
  const [reason, setReason] = useState('')
  const approve = useMutation({
    ...approveApprovalMutation(),
    onSuccess: (result) => {
      if (result.approval.status === 'failed') {
        toast.error(`Not applied: ${result.approval.reason ?? 'it no longer fits'}`)
      } else {
        toast.success('Approved')
      }
      if (result.webhook_url) onWebhookUrl(result.webhook_url)
      onDecided()
    },
    onError: (error) => {
      toast.error(problemMessage(error))
      onDecided()
    },
  })
  const reject = useMutation({
    ...rejectApprovalMutation(),
    onSuccess: () => {
      toast('Rejected')
      onDecided()
    },
    onError: (error) => {
      toast.error(problemMessage(error))
      onDecided()
    },
  })
  const busy = approve.isPending || reject.isPending
  const path = { path: { id: approval.id } }

  return (
    <section
      aria-label={`Approval: ${approval.summary}`}
      className="grid gap-3 rounded-xl border border-amber-500/40 bg-amber-500/5 p-4 text-sm"
    >
      <p className="flex items-start gap-2 font-medium">
        <ShieldQuestionIcon className="mt-0.5 size-4 shrink-0 text-amber-500" />
        <span>
          {agent.name} wants to {approval.summary}
        </span>
      </p>
      <dl className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-3 gap-y-1 text-xs">
        {approval.fields.map((field) => (
          <FieldRow key={field.label} field={field} />
        ))}
      </dl>
      {approval.note && <p className="text-xs text-muted-foreground">{approval.note}</p>}
      {owner ? (
        // Not a form: Enter in the reason must not approve.
        <div className="grid gap-3">
          <div className="grid gap-1.5">
            <Label htmlFor={reasonId} className="text-xs font-normal text-muted-foreground">
              Reason, if you reject it (the agent is told)
            </Label>
            <Input
              id={reasonId}
              value={reason}
              maxLength={2000}
              onChange={(event) => setReason(event.target.value)}
              disabled={busy}
            />
          </div>
          <div className="flex flex-wrap gap-2">
            <Button type="button" size="sm" disabled={busy} onClick={() => approve.mutate(path)}>
              Approve
            </Button>
            <Button
              type="button"
              size="sm"
              variant="outline"
              disabled={busy}
              onClick={() => reject.mutate({ ...path, body: { reason: reason.trim() || null } })}
            >
              Reject
            </Button>
          </div>
        </div>
      ) : (
        <p className="text-xs text-muted-foreground">Waiting for an owner of this space to approve or reject it.</p>
      )}
    </section>
  )
}

/** One row of the definition: a value added, removed, changed or kept. */
function FieldRow({ field }: { field: ApprovalField }) {
  const { before, after } = field
  const changed = before != null && after != null && before !== after
  return (
    <div className="contents">
      <dt className={cn('text-muted-foreground', (changed || before == null || after == null) && 'font-medium')}>
        {field.label}
      </dt>
      <dd className="grid gap-0.5 font-mono whitespace-pre-line wrap-anywhere">
        {before != null && before !== after && (
          <del className="text-destructive" aria-label={`${field.label} before`}>
            {before}
          </del>
        )}
        {after != null && (
          <span className={cn(after !== before && 'text-emerald-600 dark:text-emerald-400')}>
            {after !== before && <span className="sr-only">{`${field.label} after: `}</span>}
            {after}
          </span>
        )}
      </dd>
    </div>
  )
}
