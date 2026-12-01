---
title: Health checks and monitoring
description: "Probe the server from Docker, Kubernetes or an uptime monitor, and spot agents that keep failing."
group: Deploy
order: 9
---

Tuttofare reports health at two levels: the **server** (is it up, and can it reach its database?) and each
**agent** (is its process running, and how often has it crashed?).

## The health endpoint

```sh
curl -s https://agents.example.com/api/v1/health
```

```json
{"status":"ok","version":"0.1.0"}
```

- It needs no sign-in, so probes can call it without a token.
- Each call runs a query against the database. When the database cannot be reached, it answers `500` with a
  problem document (`"code": "internal_error"`), so a probe that checks the status code sees the outage.
- It answers once migrations have run and the server is listening. It does not wait for the pi runtime,
  which downloads in the background on first start outside the container image; that shows up as agents
  failing to start instead.
- `version` is the server's version, handy for checking that an upgrade went out.

## Docker Compose

The image has neither `curl` nor `wget`, so the check uses bash's built-in TCP support:

```yaml
services:
  tuttofare:
    image: ghcr.io/mattsverse/tuttofare:latest
    healthcheck:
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
```

`docker ps` then shows the container as `healthy`, and other services can wait for it with
`depends_on: { tuttofare: { condition: service_healthy } }`. Change `8080` if you set another
`TUTTOFARE_LISTEN` port.

## Kubernetes

```yaml
livenessProbe:
  httpGet:
    path: /api/v1/health
    port: 8080
  periodSeconds: 30
  failureThreshold: 3
readinessProbe:
  httpGet:
    path: /api/v1/health
    port: 8080
  periodSeconds: 10
```

> [!WARNING]
> Run one replica. Several servers on one database would each start every agent, and a data directory
> can only be used by one server at a time.

## Uptime monitors and load balancers

Point any HTTP monitor (Uptime Kuma, Better Stack, a cloud load balancer's target check) at
`https://<your origin>/api/v1/health` and alert on anything but `200`.

## Agent health

A healthy server can still have agents that keep crashing, for example because a provider key was revoked.
Each agent has a status:

| Field | Meaning |
| --- | --- |
| `state` | `stopped`, `starting`, `running` or `backoff` (waiting to restart after a crash). |
| `restarts` | Unplanned restarts since the agent was last started. |
| `last_error` | Why the last start failed or the process exited. |
| `busy` | Working on a prompt right now. |
| `pending_input` | Questions waiting for a person. |

How restarts work:

- A process that exits on its own restarts after 1 second, then 2, 4 and so on, up to a minute between
  tries.
- Once a process has stayed up for a minute, it counts as healthy again and the delay starts over.
- A start fails if pi does not answer within 30 seconds.

The sidebar shows these states as the dot next to each agent, and the agent's panel shows `last_error`.
From a script, list a space's agents and pick out the ones in trouble:

```sh
curl -s https://agents.example.com/api/v1/spaces/<space-id>/agents \
  -H "Authorization: Bearer $TOKEN" |
  jq '.[] | select(.status.state == "backoff" or .status.restarts > 0)
          | {name, state: .status.state, restarts: .status.restarts, error: .status.last_error}'
```

`GET /api/v1/spaces/{space_id}/agents/events` streams the status of a space's agents, if you would rather
watch than poll. It is a Durable Streams stream like a conversation's: read from `offset=-1` it has every
agent, and from an offset each agent that changed since, as it is now, or `removed` once deleted. Offsets
last as long as the server runs; one from before a restart answers `410`, so read from `-1` again. See [HTTP API](/docs/api) for signing in from a script.

## Logs

The server logs to standard output: `docker logs tuttofare`, `journalctl -u tuttofare`, or your
platform's log viewer. Set `RUST_LOG` for more detail, for example `RUST_LOG=info,tower_http=debug` to log
every request. Webhook URLs are redacted from request logs.
