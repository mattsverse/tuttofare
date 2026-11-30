---
title: Configuration reference
description: "Every setting of tuttofare serve, as a flag or an environment variable."
group: Deploy
order: 8
---

Each setting is a flag of `tuttofare serve` or an environment variable; the flag wins when both are set.
The defaults suit a development checkout. The container image changes four of them, shown in the last
column.

## Server

| Variable | Flag | Default | In the image |
| --- | --- | --- | --- |
| `TUTTOFARE_ORIGIN` | `--origin` | `http://127.0.0.1:8888` | |
| `TUTTOFARE_LISTEN` | `--listen` | `127.0.0.1:8787` | `0.0.0.0:8080` |
| `TUTTOFARE_DATABASE_URL` | `--database-url` | `sqlite://data/tuttofare.db` | `sqlite:///data/tuttofare.db` |
| `TUTTOFARE_DATA_DIR` | `--data-dir` | `data` | `/data` |
| `TUTTOFARE_SECRET_KEY` | `--secret-key` | `<data-dir>/secret.key` | |
| `TUTTOFARE_CONNECTOR_CATALOG` | `--connector-catalog` | the `tuttofare-connectors` repository | |
| `RUST_LOG` | | `info,tower_http=info,sqlx=warn` | |

- **`TUTTOFARE_ORIGIN`**: the public URL people open in a browser. Writes from any other origin are
  refused. An `https://` origin turns on secure cookies. Passkeys work only on a domain name
  (`localhost` counts), not an IP address: use `http://localhost:8888` rather than
  `http://127.0.0.1:8888` to try them locally.
- **`TUTTOFARE_DATABASE_URL`**: `sqlite://path/to/file.db` (relative) or `sqlite:///abs/path.db`, or
  `postgres://user:password@host:5432/db`. See [Postgres](/docs/postgres).
- **`TUTTOFARE_DATA_DIR`**: agents' files and history (`agents/<id>/`), the lock file and, unless set by
  variable, the secret key.
- **`TUTTOFARE_SECRET_KEY`**: 32 bytes, base64 (`openssl rand -base64 32`). Encrypts secrets, connector
  credentials and secret manager credentials. Without it the server creates `secret.key` on first start.
- **`TUTTOFARE_CONNECTOR_CATALOG`**: the URL of the connector catalog's `index.json`. An empty value turns
  the catalog off.
- **`RUST_LOG`**: log filter, for example `info,tower_http=debug`.

## Agent runtime

| Variable | Flag | Default | In the image |
| --- | --- | --- | --- |
| `TUTTOFARE_RUNTIME_DIR` | `--runtime-dir` | `data/runtimes` | `/opt/tuttofare/runtimes` |
| `TUTTOFARE_PI_BIN` | `--pi-bin` | the pinned pi release | |

Set `TUTTOFARE_PI_BIN` to use your own pi executable instead of the pinned release.

## Computers

| Variable | Flag | Default |
| --- | --- | --- |
| `TUTTOFARE_DOCKER_BIN` | `--docker-bin` | `docker` |
| `TUTTOFARE_DOCKER_IMAGE` | `--docker-image` | `tuttofare-desktop` |
| `TUTTOFARE_BOAT_API_URL` | `--boat-api-url` | `https://boat.dev/api/v1` |
| `TUTTOFARE_BOAT_CLIENT_ID` | `--boat-client-id` | none |
| `TUTTOFARE_BOAT_CLIENT_SECRET` | `--boat-client-secret` | none |
| `TUTTOFARE_BOAT_OAUTH_ISSUER` | `--boat-oauth-issuer` | `https://boat.dev` |

- The Docker provider uses the server user's Docker context, or `DOCKER_HOST`.
- `TUTTOFARE_DOCKER_IMAGE` is the image new Docker computers start from when none is chosen.
  `tuttofare-desktop` is built by Tuttofare itself the first time it is needed (about 1.3 GB to download).
- Set the boat client ID (and secret, unless the app was made with `--no-secret`) to let owners connect
  boat.dev by signing in instead of pasting an API key. See [Computers](/docs/computers#boatdev).

## Chat apps

| Variable | Flag | Default |
| --- | --- | --- |
| `TUTTOFARE_TELEGRAM_API_URL` | `--telegram-api-url` | `https://api.telegram.org` |
| `TUTTOFARE_DISCORD_API_URL` | `--discord-api-url` | `https://discord.com/api/v10` |
| `TUTTOFARE_SLACK_API_URL` | `--slack-api-url` | `https://slack.com/api` |

Only change these to point at a proxy or a test server. See [Chat apps](/docs/chat-apps).

## Files in the data directory

| Path | What |
| --- | --- |
| `tuttofare.db` | The SQLite database, when you use SQLite (with `-wal` and `-shm` files beside it). |
| `secret.key` | The encryption key, unless `TUTTOFARE_SECRET_KEY` is set. |
| `agents/<id>/home` | pi's settings and the agent's instructions. Tuttofare rewrites parts of it at each start. |
| `agents/<id>/work` | The agent's working directory. |
| `agents/<id>/sessions` | Conversation history; restarts resume from it. |
| `runtimes/pi/<version>` | The downloaded pi release (outside the image). |
| `tuttofare.lock` | Held while a server runs, so two cannot share the directory. |
