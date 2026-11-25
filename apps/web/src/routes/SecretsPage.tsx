import { deleteSecretMutation, listSecretsOptions, listSecretsQueryKey, problemMessage, putSecretMutation } from '@tuttofare/api'
import { useMutation, useQuery } from '@tanstack/react-query'
import { toast } from 'sonner'
import { Field } from '@/components/Field'
import { Button } from '@/components/ui/button'
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from '@/components/ui/card'
import { formText } from '@/lib/form'
import { queryClient } from '@/lib/query'
import { useSpacePath } from '@/lib/space'

const dateFormat = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'short' })
export function SecretsPage() {
  const path = useSpacePath()
  const refresh = () => queryClient.invalidateQueries({ queryKey: listSecretsQueryKey(path) })
  const secrets = useQuery(listSecretsOptions(path))
  const put = useMutation({
    ...putSecretMutation(),
    onSuccess: (secret) => {
      toast.success(`Saved ${secret.name}. Restart running agents to use it.`)
      return refresh()
    },
  })
  const remove = useMutation({
    ...deleteSecretMutation(),
    onSuccess: () => refresh(),
    onError: (error) => toast.error(problemMessage(error)),
  })

  return (
    <div className="grid gap-6">
      <Card>
        <CardHeader>
          <CardTitle>Secrets</CardTitle>
          <CardDescription>
            Environment variables for the space's agents, such as <code>ANTHROPIC_API_KEY</code> or <code>OPENAI_API_KEY</code>.
            They are stored encrypted and cannot be read back. Provider keys are easier to manage in Providers, and the
            boat.dev key lives in Computers. Only owners see this page.
          </CardDescription>
        </CardHeader>
        <CardContent className="grid gap-3">
          {secrets.data?.length === 0 && <p className="text-sm text-muted-foreground">No secrets yet.</p>}
          {secrets.data?.map((secret) => (
            <div key={secret.name} className="flex items-center gap-4 rounded-lg border p-3 text-sm">
              <div className="min-w-0 flex-1">
                <p className="truncate font-mono">{secret.name}</p>
                <p className="text-muted-foreground">Updated {dateFormat.format(secret.updated_at)}</p>
              </div>
              <Button
                variant="outline"
                size="sm"
                onClick={() => {
                  if (confirm(`Delete ${secret.name}?`)) remove.mutate({ path: { ...path.path, name: secret.name } })
                }}
              >
                Delete
              </Button>
            </div>
          ))}
        </CardContent>
      </Card>

      <Card>
        <CardHeader>
          <CardTitle>Add or replace a secret</CardTitle>
        </CardHeader>
        <CardContent>
          <form
            className="grid gap-4"
            onSubmit={(event) => {
              event.preventDefault()
              const form = event.currentTarget
              const data = new FormData(form)
              put.mutate(
                { path: { ...path.path, name: formText(data, 'name').trim() }, body: { value: formText(data, 'value') } },
                { onSuccess: () => form.reset() },
              )
            }}
          >
            <Field
              label="Name"
              name="name"
              required
              pattern="[A-Z_][A-Z0-9_]*"
              title="Upper-case letters, digits and _"
              placeholder="ANTHROPIC_API_KEY"
              spellCheck={false}
              autoCapitalize="characters"
            />
            <Field label="Value" name="value" type="password" required autoComplete="off" />
            {put.isError && (
              <p role="alert" className="text-sm text-destructive">
                {problemMessage(put.error)}
              </p>
            )}
            <Button type="submit" disabled={put.isPending} className="justify-self-start">
              Save secret
            </Button>
          </form>
        </CardContent>
      </Card>
    </div>
  )
}
