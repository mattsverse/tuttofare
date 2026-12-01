import type { InputRequest } from '@tuttofare/api'
import { useId, useState } from 'react'
import { ApprovalQuestion } from '@/components/ApprovalQuestion'
import { Button } from '@/components/ui/button'
import { Textarea } from '@/components/ui/textarea'
import type { InputPayload } from '@/lib/agui'
import { isApproval, pickPayload } from '@/lib/questions'
import { cn } from '@/lib/utils'

const SEND_KEY = typeof navigator !== 'undefined' && /Mac|iPhone|iPad/.test(navigator.userAgent) ? '⌘' : 'Ctrl'

/**
 * A free-text box for answers: Enter starts a new line, Ctrl/⌘+Enter sends the form it is in. It
 * grows with its text up to a maximum height, then scrolls.
 */
function AnswerBox({ className, ...props }: React.ComponentProps<typeof Textarea>) {
  return (
    <Textarea
      className={cn('max-h-60 resize-none', className)}
      onKeyDown={(event) => {
        if (event.key === 'Enter' && (event.metaKey || event.ctrlKey) && !event.nativeEvent.isComposing) {
          event.preventDefault()
          event.currentTarget.form?.requestSubmit()
        }
      }}
      {...props}
    />
  )
}

function SendRow({ disabled, hint }: { disabled: boolean; hint?: string }) {
  return (
    <div className="flex flex-wrap items-center gap-3">
      <Button type="submit" size="sm" disabled={disabled}>
        Send
      </Button>
      <span className="text-xs text-muted-foreground">{hint ?? `Enter for a new line, ${SEND_KEY}+Enter to send`}</span>
    </div>
  )
}

/** A text answer (pi's `input` and `editor` dialogs, and `ask_user`'s "text"). */
export function TextAnswer({
  request,
  busy,
  onAnswer,
}: {
  request: InputRequest
  busy: boolean
  onAnswer: (payload: InputPayload) => void
}) {
  const [text, setText] = useState(request.prefill ?? '')
  // A typed question needs words; pi's own dialogs take whatever is there, even nothing.
  const empty = request.ask != null && !text.trim()
  return (
    <form
      className="grid gap-2"
      onSubmit={(event) => {
        event.preventDefault()
        if (!busy && !empty) onAnswer({ value: text })
      }}
    >
      <AnswerBox
        autoFocus
        value={text}
        readOnly={busy}
        placeholder={request.placeholder ?? 'Your answer'}
        aria-label="Your answer"
        onChange={(event) => setText(event.target.value)}
      />
      <SendRow disabled={busy || empty} />
    </form>
  )
}

/** The answering controls that fit the question: approval, picking, or text. Takeovers are handled elsewhere. */
export function QuestionAnswer({
  request,
  busy,
  onAnswer,
}: {
  request: InputRequest
  busy: boolean
  onAnswer: (payload: InputPayload) => void
}) {
  if (request.kind === 'select' && isApproval(request)) return <ApprovalQuestion request={request} busy={busy} onAnswer={onAnswer} />
  if (request.kind === 'confirm' || request.kind === 'multi_select' || request.kind === 'select') {
    return <PickAnswer request={request} busy={busy} onAnswer={onAnswer} />
  }
  if (request.kind === 'input' || request.kind === 'editor') return <TextAnswer request={request} busy={busy} onAnswer={onAnswer} />
  return null
}

/**
 * Picking from options: `confirm` (yes or no, labels in `options`), `select` (one) and
 * `multi_select` (any, as checkboxes). Without `allow_other`, a confirm or a select answers with
 * one click. With it, the person may add a note to their pick, or answer with the note alone.
 */
export function PickAnswer({
  request,
  busy,
  onAnswer,
}: {
  request: InputRequest
  busy: boolean
  onAnswer: (payload: InputPayload) => void
}) {
  const confirm = request.kind === 'confirm'
  const multiple = request.kind === 'multi_select'
  const labels = confirm ? [request.options[0] ?? 'Yes', request.options[1] ?? 'No'] : request.options
  const [picked, setPicked] = useState<ReadonlySet<number>>(() => new Set())
  const [note, setNote] = useState('')
  const noteId = useId()

  const answer = (indices: number[], text: string) => {
    const extra = text.trim() ? { note: text } : {}
    if (indices.length === 0) {
      if (text.trim()) onAnswer({ value: text })
    } else if (multiple) {
      onAnswer({ selected: indices.flatMap((index) => labels[index] ?? []), ...extra })
    } else {
      // pi's own select takes no note.
      const payload = pickPayload(request, indices[0] ?? 0)
      onAnswer(request.kind === 'select' && request.ask == null ? payload : { ...payload, ...extra })
    }
  }

  if (!multiple && !request.allow_other) {
    return (
      <div className="flex flex-wrap gap-2">
        {labels.map((label, index) => (
          <Button
            key={label}
            size="sm"
            variant={confirm && index === 0 ? 'default' : 'outline'}
            disabled={busy}
            onClick={() => answer([index], '')}
          >
            {label}
          </Button>
        ))}
      </div>
    )
  }

  const ready = picked.size > 0 || (request.allow_other && note.trim() !== '')
  return (
    <form
      className="grid gap-3"
      onSubmit={(event) => {
        event.preventDefault()
        if (ready && !busy) answer([...picked].toSorted((a, b) => a - b), request.allow_other ? note : '')
      }}
    >
      {multiple ? (
        <fieldset className="grid gap-2" disabled={busy}>
          <legend className="sr-only">Pick any</legend>
          {labels.map((label, index) => (
            <label key={label} className="flex cursor-pointer items-start gap-2">
              <input
                type="checkbox"
                className="mt-0.5 size-4 shrink-0 accent-primary"
                checked={picked.has(index)}
                onChange={(event) => {
                  const { checked } = event.target
                  setPicked((current) => {
                    const next = new Set(current)
                    if (checked) next.add(index)
                    else next.delete(index)
                    return next
                  })
                }}
              />
              <span className="whitespace-pre-wrap">{label}</span>
            </label>
          ))}
        </fieldset>
      ) : (
        <div className="flex flex-wrap gap-2" role="group" aria-label="Pick one">
          {labels.map((label, index) => (
            <Button
              key={label}
              type="button"
              aria-pressed={picked.has(index)}
              size="sm"
              variant={picked.has(index) ? 'default' : 'outline'}
              disabled={busy}
              onClick={() => setPicked(new Set(picked.has(index) ? [] : [index]))}
            >
              {label}
            </Button>
          ))}
        </div>
      )}
      {request.allow_other && (
        <div className="grid gap-1.5">
          <label htmlFor={noteId} className="text-xs text-muted-foreground">
            Add a note, or answer in your own words
          </label>
          <AnswerBox id={noteId} value={note} placeholder="Optional" disabled={busy} onChange={(event) => setNote(event.target.value)} />
        </div>
      )}
      <SendRow disabled={busy || !ready} hint={request.allow_other ? undefined : 'Pick at least one'} />
    </form>
  )
}
