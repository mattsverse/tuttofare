---
title: Postgres
description: "Store Tuttofare's database in Postgres instead of SQLite."
group: Deploy
order: 2
---

SQLite is the default and needs no setup: the server creates the file, switches it to WAL mode and runs
migrations on start. Use Postgres when you already run it, want managed backups, or keep databases off the
application host.

Point `TUTTOFARE_DATABASE_URL` at the database:

```sh
TUTTOFARE_DATABASE_URL=postgres://tuttofare:password@db.internal:5432/tuttofare
```

Both `postgres://` and `postgresql://` work. The database must exist; the server creates its tables and
applies migrations itself on every start. To apply them without starting the server, run
`tuttofare migrate`.

> [!IMPORTANT]
> Postgres replaces the database only. Agents' files, conversation history and `secret.key` still live in
> the data directory, so keep `/data` on a persistent volume either way.

## Docker Compose with Postgres

```yaml
# compose.yaml
services:
  postgres:
    image: postgres:18
    restart: unless-stopped
    environment:
      POSTGRES_USER: tuttofare
      POSTGRES_PASSWORD: ${POSTGRES_PASSWORD:?set POSTGRES_PASSWORD}
      POSTGRES_DB: tuttofare
    volumes:
      - postgres:/var/lib/postgresql
    healthcheck:
      test: ["CMD-SHELL", "pg_isready -U tuttofare -d tuttofare"]
      interval: 5s
      retries: 10

  tuttofare:
    image: ghcr.io/mattsverse/tuttofare:latest
    restart: unless-stopped
    depends_on:
      postgres:
        condition: service_healthy
    ports:
      - "8080:8080"
    environment:
      TUTTOFARE_ORIGIN: https://agents.example.com
      TUTTOFARE_DATABASE_URL: postgres://tuttofare:${POSTGRES_PASSWORD}@postgres:5432/tuttofare
    volumes:
      - tuttofare:/data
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

volumes:
  postgres:
  tuttofare:
```

```sh
echo "POSTGRES_PASSWORD=$(openssl rand -hex 24)" > .env
docker compose up -d
docker compose ps                         # both services should become "healthy"
docker compose logs tuttofare | grep setup
```

The two health checks cover different things. `depends_on` with `service_healthy` only holds Tuttofare back
until Postgres accepts connections at startup. Tuttofare's own check calls `GET /api/v1/health`, which
queries the database each time, so the container turns `unhealthy` if Postgres later goes away or the
credentials stop working. See [Health checks and monitoring](/docs/health-checks).

The password goes inside a URL: generate it from URL-safe characters (as `openssl rand -hex` does) or
percent-encode it.

> [!IMPORTANT]
> From Postgres 18, the official image keeps its data in a versioned folder
> (`/var/lib/postgresql/18/docker`), so the volume is mounted at `/var/lib/postgresql`, not at
> `/var/lib/postgresql/data` as in Compose files written for 17 and earlier. A volume that already holds a
> Postgres 17 database is not upgraded by changing the tag: dump it with `pg_dump` and restore it into the
> new version, or run `pg_upgrade`.

## Postgres for local development

The repository's `compose.yaml` has a development Postgres:

```sh
just dev-postgres
TUTTOFARE_DATABASE_URL=postgres://tuttofare:tuttofare@127.0.0.1:5432/tuttofare just dev
```

Set `TUTTOFARE_POSTGRES_PORT=55432` (and use that port in the URL) when 5432 is taken.

## Switching an existing install

There is no built-in copy between SQLite and Postgres. Pointing an existing install at an empty Postgres
database starts a fresh one, with a new setup link. Agents' folders in the data directory are not reused by
the new database.

## Limits

- One server per database: several servers on the same Postgres database would each start every agent.
- The schema is kept the same on both backends, so features do not depend on which one you choose.
