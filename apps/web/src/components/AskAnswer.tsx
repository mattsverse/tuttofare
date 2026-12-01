import type { InputRequest } from '@tuttofare/api'
import { useEffect, useId, useRef, useState } from 'react'
import { ApprovalQuestion } from '@/components/ApprovalQuestion'
import { Button } from '@/components/ui/button'
import { Textarea } from '@/components/ui/textarea'
import { type FormAnswer as FormAnswerPayload, type InputPayload, zFormAnswer } from '@/lib/agui'
import {
  type Draft,
  type FormQuestion,
  describeAnswer,
  draftAnswer,
  emptyDraft,
  formQuestionRequest,
  isApproval,
  pickPayload,
} from '@/lib/questions'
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
  if (request.kind === 'form') return <FormAnswer key={request.id} request={request} busy={busy} onAnswer={onAnswer} />
  return null
}

/**
 * A form of typed questions. One question looks like a question on its own; several go one at a
 * time (Back keeps what was given), then a review of every answer that sends them all.
 */
function FormAnswer({
  request,
  busy,
  onAnswer,
}: {
  request: InputRequest
  busy: boolean
  onAnswer: (payload: InputPayload) => void
}) {
  const { questions } = request
  const [drafts, setDrafts] = useState<readonly Draft[]>(() => questions.map(() => emptyDraft))
  // `questions.length` is the review.
  const [step, setStep] = useState(0)
  // Editing an answer picked from the review goes back to it.
  const [fromReview, setFromReview] = useState(false)
  const form = useRef<HTMLFormElement>(null)
  // Moving to another step drops the focused control (a text box, a review item), which would
  // leave the focus on the page, out of reach of Ctrl/⌘+Enter: keep it in the form.
  const moved = useRef(false)
  useEffect(() => {
    if (!moved.current) return
    moved.current = false
    if (!form.current?.contains(document.activeElement)) form.current?.querySelector<HTMLElement>('button[type="submit"]')?.focus()
  })
  const goTo = (next: number) => {
    moved.current = true
    setStep(next)
  }
  const [only] = questions
  if (questions.length === 1 && only) {
    return (
      <QuestionAnswer
        request={formQuestionRequest(request, only)}
        busy={busy}
        onAnswer={(payload) => onAnswer({ answers: [zFormAnswer.parse(payload)] })}
      />
    )
  }

  const answers = questions.map((question, index) => draftAnswer(question, drafts[index] ?? emptyDraft))
  const reviewing = step >= questions.length
  const question = questions[step]
  const ready = reviewing ? answers.every(Boolean) : answers[step] !== undefined
  const advance = () => {
    if (busy || !ready) return
    if (reviewing) {
      onAnswer({ answers: answers.flatMap((answer) => answer ?? []) })
    } else {
      goTo(fromReview ? questions.length : step + 1)
    }
  }

  return (
    <form
      ref={form}
      className="grid gap-3"
      aria-label={reviewing ? 'Review your answers' : `Question ${step + 1} of ${questions.length}`}
      onSubmit={(event) => {
        event.preventDefault()
        advance()
      }}
      onKeyDown={(event) => {
        // The text boxes send the form themselves.
        if (event.key === 'Enter' && (event.metaKey || event.ctrlKey) && !event.defaultPrevented && !event.nativeEvent.isComposing) {
          event.preventDefault()
          advance()
        }
      }}
    >
      <p className="text-xs text-muted-foreground" aria-live="polite">
        {reviewing ? 'Review your answers' : `Question ${step + 1} of ${questions.length}`}
      </p>
      {reviewing || !question ? (
        <FormReview
          questions={questions}
          answers={answers}
          busy={busy}
          onEdit={(index) => {
            goTo(index)
            setFromReview(true)
          }}
        />
      ) : (
        <FormStep
          // A fresh step for each question: its note box and focus start over.
          key={step}
          question={question}
          draft={drafts[step] ?? emptyDraft}
          busy={busy}
          onChange={(draft) => setDrafts((current) => current.map((old, index) => (index === step ? draft : old)))}
        />
      )}
      <div className="flex flex-wrap items-center gap-3">
        {step > 0 && (
          <Button type="button" size="sm" variant="outline" disabled={busy} onClick={() => goTo(step - 1)}>
            Back
          </Button>
        )}
        <Button type="submit" size="sm" disabled={busy || !ready}>
          {reviewing ? 'Send' : fromReview || step === questions.length - 1 ? 'Review' : 'Next'}
        </Button>
        <span className="text-xs text-muted-foreground">
          {SEND_KEY}+Enter for {reviewing ? 'Send' : 'Next'}
        </span>
      </div>
    </form>
  )
}

/** Every question of a form with its answer; picking one goes back to edit it. */
function FormReview({
  questions,
  answers,
  busy,
  onEdit,
}: {
  questions: readonly FormQuestion[]
  answers: readonly (FormAnswerPayload | undefined)[]
  busy: boolean
  onEdit: (index: number) => void
}) {
  return (
    <ol className="grid gap-1.5">
      {questions.map((question, index) => {
        const answer = answers[index]
        return (
          // Questions never move: the position is their identity.
          // react-doctor-disable-next-line react-doctor/no-array-index-as-key
          <li key={index}>
            <button
              type="button"
              className="grid w-full cursor-pointer gap-0.5 rounded-lg border bg-background px-3 py-2 text-left hover:bg-muted/50 disabled:cursor-default"
              disabled={busy}
              onClick={() => onEdit(index)}
            >
              <span className="text-xs text-muted-foreground">
                {index + 1}. {question.title}
              </span>
              <span className="whitespace-pre-wrap">{answer ? describeAnswer(question, answer) : 'No answer'}</span>
            </button>
          </li>
        )
      })}
    </ol>
  )
}

/** The controls for one question of a form, showing `draft` and reporting each change. */
function FormStep({
  question,
  draft,
  busy,
  onChange,
}: {
  question: FormQuestion
  draft: Draft
  busy: boolean
  onChange: (draft: Draft) => void
}) {
  const noteId = useId()
  const multiple = question.ask === 'multi_choice'
  const picked = new Set(draft.picked)
  return (
    <div className="grid gap-3">
      <p className="font-medium whitespace-pre-wrap">{question.title}</p>
      {question.ask === 'text' ? (
        <AnswerBox
          autoFocus
          value={draft.text}
          readOnly={busy}
          placeholder="Your answer"
          aria-label="Your answer"
          onChange={(event) => onChange({ ...draft, text: event.target.value })}
        />
      ) : multiple ? (
        <fieldset className="grid gap-2" disabled={busy}>
          <legend className="sr-only">Pick any</legend>
          {question.options.map((label, index) => (
            <label key={label} className="flex cursor-pointer items-start gap-2">
              <input
                type="checkbox"
                className="mt-0.5 size-4 shrink-0 accent-primary"
                checked={picked.has(index)}
                onChange={(event) => {
                  const next = new Set(picked)
                  if (event.target.checked) next.add(index)
                  else next.delete(index)
                  onChange({ ...draft, picked: [...next] })
                }}
              />
              <span className="whitespace-pre-wrap">{label}</span>
            </label>
          ))}
        </fieldset>
      ) : (
        <div className="flex flex-wrap gap-2" role="group" aria-label="Pick one">
          {question.options.map((label, index) => (
            <Button
              key={label}
              type="button"
              aria-pressed={picked.has(index)}
              size="sm"
              variant={picked.has(index) ? 'default' : 'outline'}
              disabled={busy}
              onClick={() => onChange({ ...draft, picked: picked.has(index) ? [] : [index] })}
            >
              {label}
            </Button>
          ))}
        </div>
      )}
      {question.allow_other && (
        <div className="grid gap-1.5">
          <label htmlFor={noteId} className="text-xs text-muted-foreground">
            Add a note, or answer in your own words
          </label>
          <AnswerBox
            id={noteId}
            value={draft.text}
            placeholder="Optional"
            disabled={busy}
            onChange={(event) => onChange({ ...draft, text: event.target.value })}
          />
        </div>
      )}
    </div>
  )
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
