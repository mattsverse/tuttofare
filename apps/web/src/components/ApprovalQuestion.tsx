import { type InputField, type InputRequest, problemMessage, startConnectorSignInMutation } from '@tuttofare/api'
import { useMutation } from '@tanstack/react-query'
import { ExternalLinkIcon } from 'lucide-react'
import { useId, useState } from 'react'
import { toast } from 'sonner'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { Label } from '@/components/ui/label'
import type { InputPayload } from '@/lib/agui'
import { useIsSpaceOwner } from '@/lib/space'

const selectClass = 'h-8 w-full rounded-lg border border-input bg-transparent px-2 text-sm dark:bg-input/30'

/**
 * The answer part of one of Tuttofare's own questions, such as an agent asking to add a connector:
 * fields to fill in (sent with the first option), answers only owners may give, and a sign-in that
 * answers the question by itself once it completes.
 */
export function ApprovalQuestion({
  request,
  busy,
  onAnswer,
}: {
  request: InputRequest
  busy: boolean
  onAnswer: (payload: InputPayload) => void
}) {
  const owner = useIsSpaceOwner()
  const [values, setValues] = useState<Record<string, string>>(() =>
    Object.fromEntries(
      request.fields.map((field) => [
        field.name,
        // A required choice without a value starts on its first option, as the select shows.
        field.value ?? (field.required ? (field.options[0] ?? '') : ''),
      ]),
    ),
  )
  const allowed = owner || !request.owners_only
  const [submit, ...others] = request.options

  return (
    <form
      className="grid gap-3"
      onSubmit={(event) => {
        event.preventDefault()
        if (submit) onAnswer({ value: submit, fields: values })
      }}
    >
      {request.fields.map((field) => (
        <FieldInput
          key={field.name}
          field={field}
          disabled={!allowed || busy}
          value={values[field.name] ?? ''}
          onChange={(value) => setValues((current) => ({ ...current, [field.name]: value }))}
        />
      ))}
      {request.fields.some((field) => field.secret) && (
        <p className="text-xs text-muted-foreground">Secrets are stored encrypted. The agent never sees them.</p>
      )}
      <div className="flex flex-wrap gap-2">
        {request.sign_in_connector_id && (
          <SignInButton connectorId={request.sign_in_connector_id} disabled={!allowed || busy} />
        )}
        {submit && (
          <Button
            type="submit"
            size="sm"
            variant={request.sign_in_connector_id ? 'outline' : 'default'}
            disabled={!allowed || busy}
          >
            {submit}
          </Button>
        )}
        {others.map((option) => (
          <Button
            key={option}
            type="button"
            variant="outline"
            size="sm"
            disabled={!allowed || busy}
            onClick={() => onAnswer({ value: option })}
          >
            {option}
          </Button>
        ))}
      </div>
      {!allowed && <p className="text-xs text-muted-foreground">Only an owner of this space can answer this.</p>}
    </form>
  )
}

/** Opens the connector's OAuth sign-in in a new tab; the question answers itself when it is done. */
function SignInButton({ connectorId, disabled }: { connectorId: string; disabled: boolean }) {
  const signIn = useMutation({ ...startConnectorSignInMutation() })
  return (
    <Button
      type="button"
      size="sm"
      disabled={disabled || signIn.isPending}
      onClick={() => {
        // Opened now, while the click counts, so the browser does not block it; pointed at the
        // authorization server once Tuttofare answers.
        const tab = window.open('', '_blank')
        if (tab) tab.opener = null
        signIn.mutate(
          { path: { id: connectorId } },
          {
            onSuccess: ({ authorization_url }) => {
              if (tab) tab.location.href = authorization_url
              else window.location.assign(authorization_url)
            },
            onError: (error) => {
              tab?.close()
              toast.error(problemMessage(error))
            },
          },
        )
      }}
    >
      Sign in <ExternalLinkIcon />
    </Button>
  )
}

function FieldInput({
  field,
  value,
  disabled,
  onChange,
}: {
  field: InputField
  value: string
  disabled: boolean
  onChange: (value: string) => void
}) {
  const id = useId()
  const label = field.required ? field.label : `${field.label} (optional)`
  return (
    <div className="grid gap-2">
      <Label htmlFor={id}>{label}</Label>
      {field.options.length > 0 ? (
        <select
          id={id}
          className={selectClass}
          value={value}
          required={field.required}
          disabled={disabled}
          onChange={(event) => onChange(event.target.value)}
        >
          {!field.required && <option value="">None</option>}
          {field.options.map((option) => (
            <option key={option} value={option}>
              {option}
            </option>
          ))}
        </select>
      ) : (
        <Input
          id={id}
          type={field.secret ? 'password' : 'text'}
          autoComplete="off"
          spellCheck={false}
          value={value}
          required={field.required}
          disabled={disabled}
          placeholder={field.placeholder ?? ''}
          onChange={(event) => onChange(event.target.value)}
        />
      )}
      {field.description && <p className="text-xs text-muted-foreground">{field.description}</p>}
    </div>
  )
}
