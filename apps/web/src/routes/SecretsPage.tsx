import {
  type SecretSource,
  deleteSecretMutation,
  deleteSecretSourceMutation,
  getSecretSourceOptions,
  listSecretsOptions,
  problemMessage,
  putSecretMutation,
  putSecretSourceMutation,
} from '@tuttofare/api'
import { useMutation, useQuery } from '@tanstack/react-query'
import { useState } from 'react'
import { toast } from 'sonner'
import { Field } from '@/components/Field'
import { Button } from '@/components/ui/button'
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from '@/components/ui/card'
import { formText } from '@/lib/form'
import { queryClient } from '@/lib/query'
import { useSpacePath } from '@/lib/space'

const dateFormat = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'short' })

/** Every cached list a change of secrets touches, whatever its space: query keys match partially. */
const refresh = () =>
  Promise.all(
    ['listSecrets', 'getSecretSource', 'listProviders'].map((id) =>
      queryClient.invalidateQueries({ queryKey: [{ _id: id }] }),
    ),
  )

export function SecretsPage() {
  const path = useSpacePath()
  const source = useQuery(getSecretSourceOptions(path))
  const secrets = useQuery(listSecretsOptions(path))
  const external = source.data?.kind === 'infisical'
  const remove = useMutation({
    ...deleteSecretMutation(),
    onSuccess: () => refresh(),
    onError: (error) => toast.error(problemMessage(error)),
  })

  return (
    <div className="grid gap-6">
      {source.data && (
        <SourceCard source={source.data} localCount={external ? 0 : secrets.data?.secrets.length} />
      )}

      <Card>
        <CardHeader>
          <CardTitle>Secrets</CardTitle>
          <CardDescription>
            Environment variables for the space's agents, such as <code>ANTHROPIC_API_KEY</code> or <code>OPENAI_API_KEY</code>
            .{' '}
            {external
              ? 'They are read from Infisical when an agent starts, so change them there and restart running agents.'
              : 'They are stored encrypted and cannot be read back.'}{' '}
            Provider keys are easier to manage in Providers, and the boat.dev key lives in Computers. Only owners see this
            page.
          </CardDescription>
        </CardHeader>
        <CardContent className="grid gap-3">
          {secrets.isError && (
            <p role="alert" className="text-sm text-destructive">
              {problemMessage(secrets.error)}
            </p>
          )}
          {secrets.data?.secrets.length === 0 && <p className="text-sm text-muted-foreground">No secrets yet.</p>}
          {secrets.data?.secrets.map((secret) => (
            <div key={secret.name} className="flex items-center gap-4 rounded-lg border p-3 text-sm">
              <div className="min-w-0 flex-1">
                <p className="truncate font-mono">{secret.name}</p>
                {secret.updated_at != null && (
                  <p className="text-muted-foreground">Updated {dateFormat.format(secret.updated_at)}</p>
                )}
              </div>
              {!external && (
                <Button
                  variant="outline"
                  size="sm"
                  onClick={() => {
                    if (confirm(`Delete ${secret.name}?`)) remove.mutate({ path: { ...path.path, name: secret.name } })
                  }}
                >
                  Delete
                </Button>
              )}
            </div>
          ))}
          {secrets.data && secrets.data.skipped.length > 0 && (
            <div className="grid gap-2 pt-2">
              <p className="text-sm font-medium">Not given to agents</p>
              {secrets.data.skipped.map((secret) => (
                <div key={secret.name} className="rounded-lg border border-dashed p-3 text-sm">
                  <p className="truncate font-mono">{secret.name}</p>
                  <p className="text-muted-foreground">{secret.reason}</p>
                </div>
              ))}
            </div>
          )}
        </CardContent>
      </Card>

      {source.data?.kind === 'local' && <AddSecret />}
    </div>
  )
}

/** `localCount` is undefined while the space's local secrets are not known. */
function SourceCard({ source, localCount }: { source: SecretSource; localCount?: number }) {
  const path = useSpacePath()
  const [editing, setEditing] = useState(false)
  const disconnect = useMutation({
    ...deleteSecretSourceMutation(),
    onSuccess: () => {
      toast.success('Secrets are kept on this server again. Running agents restarted without Infisical’s.')
      return refresh()
    },
    onError: (error) => toast.error(problemMessage(error)),
  })
  const infisical = source.infisical

  return (
    <Card>
      <CardHeader>
        <CardTitle>Where secrets come from</CardTitle>
        <CardDescription>
          {source.kind === 'local'
            ? 'This server keeps the space’s secrets, encrypted. Connect Infisical to read them from a project there instead: it then is the only source, read-only.'
            : 'The space reads its secrets from Infisical, read-only. Agents do not start while Infisical cannot be reached.'}
        </CardDescription>
      </CardHeader>
      <CardContent className="grid gap-3">
        {source.kind === 'infisical' && !editing && (
          <div className="flex flex-wrap items-center gap-3 rounded-lg border p-3 text-sm">
            <div className="min-w-0 flex-1">
              <p className="font-medium">Infisical</p>
              {infisical ? (
                <p className="truncate text-muted-foreground">
                  {infisical.site_url} · project <code>{infisical.project_id}</code> · <code>{infisical.environment}</code>{' '}
                  · <code>{infisical.secret_path}</code>
                </p>
              ) : (
                <p className="text-destructive">These settings cannot be read. Connect again.</p>
              )}
            </div>
            <Button variant="ghost" size="sm" onClick={() => setEditing(true)}>
              Edit
            </Button>
            <Button
              variant="ghost"
              size="sm"
              className="text-destructive"
              onClick={() => {
                if (
                  confirm(
                    'Stop reading secrets from Infisical? The space then has no secrets until you add them here, and running agents restart.',
                  )
                )
                  disconnect.mutate(path)
              }}
            >
              Disconnect
            </Button>
          </div>
        )}
        {editing && (
          <InfisicalForm current={infisical ?? undefined} localCount={localCount} onDone={() => setEditing(false)} />
        )}
        {!editing && source.kind === 'local' && (
          <Button variant="outline" size="sm" className="justify-self-start" onClick={() => setEditing(true)}>
            Connect Infisical
          </Button>
        )}
      </CardContent>
    </Card>
  )
}

/** What connecting Infisical deletes. Unknown counts still warn. */
function deletionWarning(localCount: number | undefined): string {
  const what =
    localCount === undefined
      ? 'any secrets kept here are'
      : localCount === 1
        ? 'the secret kept here is'
        : `the ${localCount} secrets kept here are`
  const addFirst = localCount === 1 ? 'Add it' : 'Add them'
  return `Infisical becomes the only source of secrets: ${what} deleted. ${addFirst} to Infisical first. Continue?`
}

function InfisicalForm({
  current,
  localCount,
  onDone,
}: {
  current?: SecretSource['infisical']
  localCount?: number
  onDone: () => void
}) {
  const path = useSpacePath()
  const connect = useMutation({
    ...putSecretSourceMutation(),
    onSuccess: (result) => {
      const deleted = result.deleted_local_secrets
      toast.success(
        deleted > 0
          ? `Connected Infisical and deleted ${deleted === 1 ? 'the secret' : `${deleted} secrets`} kept here. Running agents restarted.`
          : 'Connected Infisical. Running agents restarted.',
      )
      onDone()
      return refresh()
    },
  })

  return (
    <form
      className="grid gap-4 rounded-lg border p-3"
      onSubmit={(event) => {
        event.preventDefault()
        if (localCount !== 0 && !confirm(deletionWarning(localCount))) return
        const data = new FormData(event.currentTarget)
        const clientSecret = formText(data, 'client_secret')
        connect.mutate({
          ...path,
          body: {
            kind: 'infisical',
            site_url: formText(data, 'site_url'),
            project_id: formText(data, 'project_id'),
            environment: formText(data, 'environment'),
            secret_path: formText(data, 'secret_path'),
            client_id: formText(data, 'client_id'),
            client_secret: clientSecret || null,
          },
        })
      }}
    >
      <p className="text-sm text-muted-foreground">
        Make a machine identity with Universal Auth in Infisical, give it read access to the project, and add a client
        secret.
      </p>
      <Field
        label="Infisical address"
        name="site_url"
        defaultValue={current?.site_url ?? 'https://app.infisical.com'}
        placeholder="https://app.infisical.com"
        spellCheck={false}
      />
      <div className="grid gap-4 sm:grid-cols-3">
        <Field label="Project ID" name="project_id" required defaultValue={current?.project_id} spellCheck={false} />
        <Field
          label="Environment"
          name="environment"
          required
          defaultValue={current?.environment ?? 'prod'}
          placeholder="prod"
          spellCheck={false}
        />
        <Field label="Folder" name="secret_path" defaultValue={current?.secret_path ?? '/'} placeholder="/" spellCheck={false} />
      </div>
      <div className="grid gap-4 sm:grid-cols-2">
        <Field label="Client ID" name="client_id" required defaultValue={current?.client_id} spellCheck={false} />
        <Field
          label="Client secret"
          name="client_secret"
          type="password"
          required={!current}
          autoComplete="off"
          placeholder={current ? 'Unchanged' : undefined}
        />
      </div>
      {connect.isError && (
        <p role="alert" className="text-sm text-destructive">
          {problemMessage(connect.error)}
        </p>
      )}
      <div className="flex gap-2">
        <Button type="submit" size="sm" disabled={connect.isPending}>
          {connect.isPending ? 'Checking…' : current ? 'Save' : 'Connect'}
        </Button>
        <Button type="button" variant="ghost" size="sm" onClick={onDone}>
          Cancel
        </Button>
      </div>
    </form>
  )
}

function AddSecret() {
  const path = useSpacePath()
  const put = useMutation({
    ...putSecretMutation(),
    onSuccess: (secret) => {
      toast.success(`Saved ${secret.name}. Restart running agents to use it.`)
      return refresh()
    },
  })

  return (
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
  )
}
