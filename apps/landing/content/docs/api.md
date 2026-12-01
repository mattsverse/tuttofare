---
title: HTTP API
description: "Everything the web app does is an HTTP API you can call from scripts."
group: Use
order: 10
---

The web app has no private back door: it uses the same `/api/v1` routes you can. They are described by an
OpenAPI document, which the binary prints:

```sh
tuttofare openapi --output openapi.json
```

## Signing in from a script

Ask for a token instead of a cookie with `"delivery": "token"`:

```sh
curl -s https://agents.example.com/api/v1/auth/login \
  -H 'Content-Type: application/json' \
  -d '{"email": "you@example.com", "password": "…", "delivery": "token"}'
```

Send it as a bearer token afterwards:

```sh
export TOKEN=…
curl -s https://agents.example.com/api/v1/spaces -H "Authorization: Bearer $TOKEN"
```

Requests without an `Origin` header (as from curl) are not subject to the cross-origin check.

## Talking to an agent

```sh
curl -s -X POST https://agents.example.com/api/v1/agents/<agent-id>/messages \
  -H "Authorization: Bearer $TOKEN" -H 'Content-Type: application/json' \
  -d '{"message": "Summarise yesterday'\''s support tickets."}'
```

`GET /api/v1/agents/{id}/events` streams the conversation as [AG-UI](https://docs.ag-ui.com) events: a
snapshot of the messages, then live runs. It follows the [Durable Streams](https://durablestreams.com)
protocol, so any of its clients can read it. Each response says where it got to in `Stream-Next-Offset`;
send that back as `?offset=` to get only what came since. Add `live=sse` to keep following over
server-sent events, or `live=long-poll` to wait for the next events:

```sh
curl -si "https://agents.example.com/api/v1/agents/<agent-id>/events?offset=-1" \
  -H "Authorization: Bearer $TOKEN" | grep -i stream-next-offset
curl -sN "https://agents.example.com/api/v1/agents/<agent-id>/events?offset=<offset>&live=sse" \
  -H "Authorization: Bearer $TOKEN"
```

## Common routes

| Route | What |
| --- | --- |
| `GET /api/v1/spaces` | Your spaces. |
| `GET /api/v1/spaces/{space_id}/agents` | A space's agents. |
| `POST /api/v1/spaces/{space_id}/agents` | Make an agent (`name`, `model`, `instructions`, …). |
| `POST /api/v1/agents/{id}/start`, `/stop`, `/abort` | Control its process or current run. |
| `POST /api/v1/agents/{id}/messages` | Send it a message. |
| `GET /api/v1/agents/{id}/events` | Its conversation, streamed. |
| `GET /api/v1/spaces/{space_id}/agents/events` | The status of the space's agents, streamed the same way. |
| `POST /api/v1/agents/{id}/triggers` | Add a schedule, webhook or watch. |
| `GET /api/v1/health` | Liveness and database check. |

## Errors

Errors are [RFC 9457](https://www.rfc-editor.org/rfc/rfc9457) problem documents with a stable `code`, and a `detail` when there is more to say:

```json
{
  "status": 404,
  "code": "not_found",
  "title": "Not Found"
}
```

## TypeScript client

The repository's `@tuttofare/api` package is a typed client generated from the OpenAPI document, with
TanStack Query helpers. The web app uses it for every call.
