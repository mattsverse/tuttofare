---
title: Secrets
description: "Give agents API keys and other values as environment variables, kept on the server or read from Infisical."
group: Use
order: 3
---

A secret is an environment variable a space's agents get when they start, such as `ANTHROPIC_API_KEY`.
Provider keys are secrets too: a built-in provider is connected when the space has the secret named after
its variable, and an OpenAI-compatible endpoint names the secret that holds its key.

Each space keeps its secrets in one place, set by its owners in **Settings → Secrets**:

- **This server** (the default): owners add and replace secrets in Tuttofare. Values are encrypted with
  the server key and can never be read back.
- **Infisical**: the space reads its secrets from a folder of an [Infisical](https://infisical.com)
  project, read-only. It is then the only source: secrets are added and changed in Infisical, and
  Tuttofare refuses to change them.

Agents read secrets when they start, so running agents see a change after a restart.

## Read secrets from Infisical

1. In Infisical, create a machine identity with **Universal Auth**, give it read access to the project,
   and add a client secret.
2. Put the secrets in an environment and folder of the project, named as environment variables, such as
   `ANTHROPIC_API_KEY`. Imported secrets count too: the folder's own value wins over an imported one, and
   a later import over an earlier one, as in Infisical. Secret references are expanded.
3. In **Settings → Secrets**, choose **Connect Infisical** and enter the address (`https://app.infisical.com`,
   `https://eu.infisical.com` or your own instance), the project ID, the environment slug, the folder, and
   the identity's client ID and secret.

Tuttofare reads the folder before saving, so settings Infisical refuses are not kept. Connecting deletes the
secrets the space kept on the server, so add them to Infisical first. Running agents restart with
Infisical's secrets.

- **Without Infisical, agents do not start.** An agent whose secrets cannot be read waits, shows why, and
  tries again until Infisical answers.
- **Not every secret is given to agents.** Names that are not environment variables, names the server sets
  itself (such as `PATH` or anything starting with `TUTTOFARE_`), and values Infisical hides from the
  identity are left out. Settings → Secrets lists them with the reason.
- **The client secret is stored on the server**, encrypted like other secrets. It is never shown again; leave
  it empty when you edit the settings to keep it. A new address or client ID needs it entered again.
- **Disconnecting** goes back to secrets kept on the server, of which the space then has none. Running agents
  restart.

The boat.dev key and sign-in stay on the server whatever the source: they are managed in Settings →
Computers and never given to agents.
