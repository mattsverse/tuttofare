---
title: Dokploy
description: "Deploy Tuttofare with Postgres on Dokploy as a Docker Compose service, with a domain and HTTPS from Traefik."
group: Deploy
order: 4
---

[Dokploy](https://dokploy.com) runs Tuttofare as a **Compose** service, with Traefik in front for the domain
and certificates.

## 1. Create the service

In a project, choose **Create Service → Compose**, keep the type **Docker Compose**, and give it a name.
Under **General**, pick a source: **Raw** to paste the file below, or a Git provider to deploy a file kept
in a repository (Raw means pasting the file again whenever it changes).

```yaml
services:
  tuttofare:
    image: ghcr.io/mattsverse/tuttofare:latest
    restart: unless-stopped
    environment:
      TUTTOFARE_ORIGIN: ${TUTTOFARE_ORIGIN:?set TUTTOFARE_ORIGIN}
      TUTTOFARE_SECRET_KEY: ${TUTTOFARE_SECRET_KEY:?set TUTTOFARE_SECRET_KEY}
      TUTTOFARE_DATABASE_URL: postgres://tuttofare:${POSTGRES_PASSWORD}@postgres:5432/tuttofare
    volumes:
      - tuttofare-data:/data
    expose:
      - "8080"
    depends_on:
      postgres:
        condition: service_healthy
    healthcheck:
      # The image has no curl: bash asks the health endpoint, which also queries Postgres.
      test:
        - CMD
        - bash
        - -c
        - >-
          exec 3<>/dev/tcp/127.0.0.1/8080 &&
          printf 'GET /api/v1/health HTTP/1.0\r\nHost: localhost\r\n\r\n' >&3 &&
          grep -q '"status":"ok"' <&3
      interval: 30s
      timeout: 5s
      start_period: 30s
      retries: 3

  postgres:
    image: postgres:18
    restart: unless-stopped
    environment:
      POSTGRES_USER: tuttofare
      POSTGRES_PASSWORD: ${POSTGRES_PASSWORD:?set POSTGRES_PASSWORD}
      POSTGRES_DB: tuttofare
    volumes:
      - postgres-data:/var/lib/postgresql
    healthcheck:
      test: ["CMD-SHELL", "pg_isready -U tuttofare -d tuttofare"]
      interval: 5s
      timeout: 5s
      retries: 10

volumes:
  tuttofare-data:
  postgres-data:
```

- `expose` instead of `ports`: Traefik reaches the container on Docker's network, so nothing is published
  on the host.
- Named volumes, not bind mounts: Dokploy's **Volume Backups** only work with named volumes.
- No `container_name`: Dokploy's logs and metrics rely on its own names.

## 2. Set the environment

Dokploy writes the **Environment** tab to a `.env` file next to the Compose file. It does not pass those
variables to containers by itself; the `${…}` references above do. Fill in:

```ini
TUTTOFARE_ORIGIN=https://agents.example.com
TUTTOFARE_SECRET_KEY=
POSTGRES_PASSWORD=
```

Generate the two secrets on any machine:

```sh
openssl rand -base64 32   # TUTTOFARE_SECRET_KEY: base64 of 32 bytes
openssl rand -hex 24      # POSTGRES_PASSWORD: URL-safe, since it goes inside the database URL
```

The `:?` in the Compose file stops the deployment with a clear error when one of them is missing.

To keep a value in one place, define it as a project or environment variable and reference it from the
service, for example `TUTTOFARE_SECRET_KEY=${{project.TUTTOFARE_SECRET_KEY}}`.

## 3. Add the domain

Open **Domains → Add Domain**:

| Field | Value |
| --- | --- |
| Service Name | `tuttofare` |
| Host | `agents.example.com` |
| Path | `/` |
| Container Port | `8080` |
| HTTPS | On |
| Certificate Provider | Let's Encrypt |

Point the host's DNS `A` record at the server first. **Host** must match `TUTTOFARE_ORIGIN`, scheme
included: Tuttofare refuses changes sent from any other origin.

Turn on **Isolated Deployments** for this service. Dokploy then puts both services and Traefik on a network
of their own. Without it, Dokploy only attaches the service with the domain to `dokploy-network`, and you
have to manage the networks of the others yourself.

> [!NOTE]
> Free generated domains (such as `*.sslip.io`) are HTTP only. They work for a quick test if
> `TUTTOFARE_ORIGIN` uses `http://` with that host, but sessions then use non-secure cookies. Use your own
> domain with HTTPS for real use.

## 4. Deploy and create the admin account

Press **Deploy**. Domain changes only apply on a deployment, so redeploy whenever you change them. Then open
**Logs** for the `tuttofare` container and look for the setup link:

```text
WARN no accounts yet. Create the admin account at https://agents.example.com/setup?token=…
```

Open it to create the first account. See [Quick start](/docs/quick-start#3-connect-a-model-provider) for
the next steps.

## Variations

- **SQLite instead of Postgres:** delete the `postgres` service, its volume, `depends_on`,
  `TUTTOFARE_DATABASE_URL` and `POSTGRES_PASSWORD`. The database then lives in `tuttofare-data`.
- **A Dokploy database service:** create a PostgreSQL database in the same project and set
  `TUTTOFARE_DATABASE_URL` to the internal connection URL it shows.
- **Other settings:** add any variable from the [configuration reference](/docs/configuration) to the
  Environment tab and reference it in the Compose file as `NAME: ${NAME}`.

## Good to know

- **Back up `TUTTOFARE_SECRET_KEY`** outside Dokploy. Without it, stored secrets and connector credentials
  cannot be read.
- **Backups:** set up **Volume Backups** for `tuttofare-data` and `postgres-data`. Deleting the service
  with its volumes ticked cannot be undone. See [Backups and upgrades](/docs/backups).
- **Upgrades:** pin a version such as `ghcr.io/mattsverse/tuttofare:0.2.0` instead of `latest`, then
  change the tag and redeploy. Migrations run on start.
- **Computers:** boat.dev computers work as they are. Docker computers need the `docker` CLI and the
  engine's socket in the container, which also gives it control of Dokploy's own containers. See
  [Docker](/docs/docker#docker-computers-from-inside-the-container) before doing that.
