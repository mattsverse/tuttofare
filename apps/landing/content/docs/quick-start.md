---
title: Quick start
description: "Run Tuttofare on your machine with Docker, create the admin account and talk to your first agent."
group: Get started
order: 2
---

You need [Docker](https://docs.docker.com/get-docker/) and an API key for a model provider, such as
Anthropic or OpenAI. To run without Docker, see [Build from source](/docs/from-source).

## 1. Start the server

```sh
docker run -d --name tuttofare -p 8080:8080 \
  -e TUTTOFARE_ORIGIN=http://localhost:8080 \
  -v tuttofare:/data \
  ghcr.io/mattsverse/tuttofare:latest
```

`TUTTOFARE_ORIGIN` must be the address you open in the browser. The server refuses changes sent from any
other origin, so `http://127.0.0.1:8080` and `http://localhost:8080` are not interchangeable.

> [!NOTE]
> Images are published to the GitHub Container Registry when a release is cut. To run code that is not
> released yet, build the image from a checkout with `docker build -t tuttofare .` and use `tuttofare` in
> place of the image name.

## 2. Create the admin account

On its first start with an empty database, the server prints a one-time setup link:

```sh
docker logs tuttofare 2>&1 | grep setup
```

```text
WARN no accounts yet. Create the admin account at http://localhost:8080/setup?token=3q2Rb…
```

Open it, then enter your name, email and a password. This account owns a space called **Personal**.

To sign in with your fingerprint, face or device PIN, add a passkey under **Profile** afterwards.

## 3. Connect a model provider

Open **Settings → Model providers**, choose a provider and paste its API key. The key is stored encrypted
as a secret of your space (for example `ANTHROPIC_API_KEY`) and given to agents when they start.

You can also add any OpenAI-compatible endpoint there, such as a local vLLM or Ollama server. See
[Models and providers](/docs/providers).

## 4. Make an agent

Press **+** next to **Agents** in the sidebar. Give it a name, pick a model and, optionally, write
instructions: who it is and what it is for. It starts right away. Say hello.

From the agent's panel you can then:

- give it a [computer](/docs/computers),
- add [schedules and webhooks](/docs/triggers),
- switch on [connectors](/docs/connectors).

## Next steps

- Running this for real? Read [Docker](/docs/docker) and [HTTPS and reverse proxies](/docs/reverse-proxy).
- Prefer Postgres? See [Postgres](/docs/postgres).
- Inviting people: [Spaces and people](/docs/spaces).
