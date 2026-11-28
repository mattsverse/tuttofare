---
title: Docker
description: "Run Tuttofare from its container image, with Docker or Docker Compose, and keep its data across upgrades."
group: Deploy
order: 1
---

The image contains the `tuttofare` binary with the web app built in, and the pinned pi runtime, installed at
build time so the server never downloads it while running. It listens on port `8080` and keeps everything
in `/data`.

On Coolify or Dokploy, follow their guides instead: [Coolify](/docs/coolify), [Dokploy](/docs/dokploy).

## docker run

```sh
docker run -d --name tuttofare --restart unless-stopped \
  -p 8080:8080 \
  -e TUTTOFARE_ORIGIN=https://agents.example.com \
  -v tuttofare:/data \
  ghcr.io/mattsverse/tuttofare:latest
```

- `TUTTOFARE_ORIGIN` is the URL people open. An `https://` origin turns on secure cookies. See
  [HTTPS and reverse proxies](/docs/reverse-proxy).
- `/data` holds the SQLite database, every agent's files and history, and `secret.key`. Mount a volume
  there, or everything is lost with the container.

Find the setup link for the first account in the logs:

```sh
docker logs tuttofare 2>&1 | grep setup
```

> [!NOTE]
> Images are published to `ghcr.io/mattsverse/tuttofare` from each release, tagged `X.Y.Z`, `X.Y` and
> `latest`. Pin a version in production. Until the release you need is published, build the image yourself
> (see below).

## Docker Compose

```yaml
# compose.yaml
services:
  tuttofare:
    image: ghcr.io/mattsverse/tuttofare:latest
    restart: unless-stopped
    ports:
      - "8080:8080"
    environment:
      TUTTOFARE_ORIGIN: https://agents.example.com
    volumes:
      - tuttofare:/data
    healthcheck:
      # The image has no curl: bash asks the health endpoint.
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
  tuttofare:
```

```sh
docker compose up -d
docker compose logs tuttofare | grep setup
```

To use Postgres instead of SQLite, see [Postgres](/docs/postgres), which has a Compose file with both
services.

## The secret key

Secrets, connector credentials and secret manager credentials are encrypted with a 32-byte key. Without
`TUTTOFARE_SECRET_KEY`, the server creates `/data/secret.key` on first start. Either way, **back it up**:
without it, the encrypted values cannot be read.

To manage the key yourself, generate one and pass it as an environment variable:

```sh
openssl rand -base64 32
```

```yaml
environment:
  TUTTOFARE_SECRET_KEY: ${TUTTOFARE_SECRET_KEY}
```

## Building the image

From a checkout of the repository:

```sh
docker build -t tuttofare .
docker run -d --name tuttofare -p 8080:8080 \
  -e TUTTOFARE_ORIGIN=http://localhost:8080 -v tuttofare:/data tuttofare
```

The build compiles the web app with bun, the server with cargo, then copies the binary and the pi runtime
into a slim Debian image with `bash`, `git`, `ripgrep` and `tzdata` (pi's tools shell out to the first
three; schedules use the time zone data).

## Docker computers from inside the container

The [Docker computer provider](/docs/computers) runs the `docker` command. The image does not include it, so
by default only boat.dev computers work in the container. To give agents Docker computers, add the CLI and
mount the engine's socket:

```dockerfile
# Dockerfile.computers
FROM ghcr.io/mattsverse/tuttofare:latest
COPY --from=docker:cli /usr/local/bin/docker /usr/local/bin/docker
```

```sh
docker build -f Dockerfile.computers -t tuttofare-with-docker .
docker run -d --name tuttofare -p 8080:8080 \
  -e TUTTOFARE_ORIGIN=https://agents.example.com \
  -v tuttofare:/data \
  -v /var/run/docker.sock:/var/run/docker.sock \
  --group-add "$(stat -c %g /var/run/docker.sock)" \
  tuttofare-with-docker
```

The server runs as the unprivileged `tuttofare` user, so `--group-add` gives it the socket's group. On
macOS, run `stat -f %g` instead.

> [!WARNING]
> Access to the Docker socket is root on the host. Agents' computers get Docker's default isolation and
> network access: treat each one as trusted with whatever the engine can reach.

## Health check

`GET /api/v1/health` answers `{"status":"ok","version":"…"}` after checking the database. The image has no
`curl`, so a Compose `healthcheck` uses bash instead: see
[Health checks and monitoring](/docs/health-checks) for a ready-made one, Kubernetes probes, and how to
spot agents that keep crashing.

## One server per data directory

The server takes a lock on `<data-dir>/tuttofare.lock`. A second server on the same volume refuses to start.
Running several servers against one Postgres database is not supported yet: each would start every agent.
