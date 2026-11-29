---
title: Coolify
description: "Deploy Tuttofare with Postgres on Coolify v4, with a generated domain, database credentials and secret key."
group: Deploy
order: 3
---

[Coolify](https://coolify.io) v4 can run Tuttofare as a Docker Compose resource. Coolify's magic
environment variables fill in everything Tuttofare needs: the public URL, the Postgres credentials and the
encryption key.

## 1. Create the resource

In your project, add a new resource and pick **Docker Compose Empty**, then paste the file below. (To keep
the file in a Git repository instead, use the **Docker Compose** build pack and point **Docker Compose
Location** at it.)

```yaml
services:
  tuttofare:
    image: ghcr.io/mattsverse/tuttofare:latest
    environment:
      # The public URL Coolify gives this service; requests are routed to port 8080.
      TUTTOFARE_ORIGIN: ${SERVICE_URL_TUTTOFARE_8080}
      # Generated once: base64 of 32 random bytes, the format the key needs.
      TUTTOFARE_SECRET_KEY: ${SERVICE_REALBASE64_32_SECRETKEY}
      TUTTOFARE_DATABASE_URL: postgres://${SERVICE_USER_POSTGRES}:${SERVICE_PASSWORD_POSTGRES}@postgres:5432/tuttofare
    volumes:
      - tuttofare-data:/data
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
    environment:
      POSTGRES_USER: ${SERVICE_USER_POSTGRES}
      POSTGRES_PASSWORD: ${SERVICE_PASSWORD_POSTGRES}
      POSTGRES_DB: tuttofare
    volumes:
      - postgres-data:/var/lib/postgresql
    healthcheck:
      test: ["CMD-SHELL", "pg_isready -U $${POSTGRES_USER} -d $${POSTGRES_DB}"]
      interval: 5s
      timeout: 5s
      retries: 10

volumes:
  tuttofare-data:
  postgres-data:
```

What the magic variables do:

| Variable | Value |
| --- | --- |
| `SERVICE_URL_TUTTOFARE_8080` | The service's URL, with its scheme. The name is the Compose service (`tuttofare`); the trailing `8080` tells Coolify's proxy which container port to send traffic to. |
| `SERVICE_USER_POSTGRES` | A random 16-character user name, shared by both services because the name is the same. |
| `SERVICE_PASSWORD_POSTGRES` | A random 32-character password without symbols, so it is safe inside the database URL. |
| `SERVICE_REALBASE64_32_SECRETKEY` | Real base64 of 32 random bytes. Use `REALBASE64`: `SERVICE_BASE64_*` is plain random text despite its name, and Tuttofare would refuse it. |

Coolify generates these once and keeps them across deployments.

> [!NOTE]
> Do not add `ports:`. Coolify's proxy reaches the container on its own network, and a published port would
> bypass it. Coolify also adds `restart: unless-stopped` for you.

## 2. Set the domain

Coolify generates a domain from your server's wildcard domain. To use your own, open the `tuttofare`
service's settings and set its domain **with the container port**:

```text
https://agents.example.com:8080
```

The `:8080` is only for routing: people open `https://agents.example.com`. Point the domain's DNS at the
server first so Coolify can get a certificate.

`TUTTOFARE_ORIGIN` follows the domain, because `SERVICE_URL_TUTTOFARE_8080` is driven by the domain setting.
In **Environment Variables**, check that it reads exactly `https://agents.example.com`: Tuttofare refuses
changes sent from any other origin.

## 3. Deploy and create the admin account

Press **Deploy**. When both services are healthy, open the `tuttofare` service's **Logs** and look for the
setup link:

```text
WARN no accounts yet. Create the admin account at https://agents.example.com/setup?token=…
```

Open it to create the first account. See [Quick start](/docs/quick-start#3-connect-a-model-provider) for
the next steps.

## Variations

- **SQLite instead of Postgres:** delete the `postgres` service, its volume, `depends_on` and
  `TUTTOFARE_DATABASE_URL`. The database then lives in `tuttofare-data`.
- **A Coolify database resource:** create a PostgreSQL resource, then set `TUTTOFARE_DATABASE_URL` to its
  internal URL. Both resources must share a network: turn on **Connect to predefined network** (under
  **Advanced**) and use the database's internal host name.
- **Other settings:** add any variable from the [configuration reference](/docs/configuration) as
  `NAME: ${NAME}`. Coolify then shows it as an editable variable, and `${NAME:?}` makes it required.

## Good to know

- **Back up the secret key.** It is in Coolify's Environment Variables as
  `SERVICE_REALBASE64_32_SECRETKEY`. Keep a copy: without it, stored secrets and connector credentials cannot
  be read. Never edit it once Tuttofare has stored secrets.
- **Back up both volumes**: `tuttofare-data` holds agents' files and history, `postgres-data` the database.
  See [Backups and upgrades](/docs/backups).
- **Upgrades:** pin a version such as `ghcr.io/mattsverse/tuttofare:0.2.0` instead of `latest`, then edit
  the tag and redeploy. Migrations run on start.
- **Computers:** boat.dev computers work as they are. Docker computers need the `docker` CLI and the
  engine's socket in the container, which also gives it control of every container on the server. See
  [Docker](/docs/docker#docker-computers-from-inside-the-container) before doing that on a shared Coolify
  server.
- **"No available server"** from the proxy usually means the container is not healthy yet or the domain
  is missing `:8080`. Tuttofare listens on `0.0.0.0:8080` in the image, so the port is the only thing to
  match.
