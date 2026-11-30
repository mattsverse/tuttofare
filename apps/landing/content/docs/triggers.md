---
title: Schedules and webhooks
description: "Start an agent's work without a person, on a cron schedule, from a webhook, or when something changes."
group: Use
order: 7
---

Triggers message an agent as a normal prompt, which is queued while the agent is busy. Each message starts
with a header saying what fired, such as `[schedule trigger "Digest" at …]`. Add them from the agent's
panel.

Triggers never start a stopped agent; such runs are recorded as skipped.

## Schedules

A schedule is a 5-field cron expression in an IANA time zone (UTC by default):

| Expression | Runs |
| --- | --- |
| `0 9 * * Mon-Fri` | Weekdays at 09:00 |
| `30 16 * * Fri` | Fridays at 16:30 |
| `0 */4 * * *` | Every four hours |
| `0 8 1 * *` | The first of each month at 08:00 |

> [!WARNING]
> Name the days of the week (`Mon-Fri`). The cron library numbers days differently from standard cron, so
> numbers would be read wrong.

Each due run fires once. Runs missed while the server was down fire once on start, then the schedule
continues from the current time.

## Webhooks

A webhook is a secret URL:

```sh
curl -X POST https://agents.example.com/api/v1/hooks/<token> \
  -H 'Content-Type: application/json' \
  -d '{"build": "main#4812", "status": "failed"}'
```

- No sign-in: the token is the secret. Only its SHA-256 is stored, the URL is shown once, and request logs
  redact it. Rotate it from the panel.
- The body (up to 64 KiB) follows the trigger's message, marked as untrusted input.
- It answers `503` while the agent is stopped, paused or not ready, so senders retry.

## Watches

A watch checks something on an interval (every 1 minute to 7 days; 15 minutes by default) and messages the agent when
the result changes:

| Source | Looks at |
| --- | --- |
| `files` | Files or folders on the agent's computer: names, sizes and modification times. |
| `url` | The body of an HTTP(S) GET. |
| `command` | What a shell command on the agent's computer prints. |
| `tool` | What a connector's tool answers. |

The first check records a baseline; later checks deliver the message with what changed. For JSON results,
`fields` limits the comparison to the keys you name (such as `id` and `modifiedTime`). `files` and `command`
watches need the agent to have a computer.

## Changes agents ask for

Agents can propose schedules, watches and webhooks of their own, and changes to them, but nothing is saved
until an owner of the space approves it:

- The request appears as a card in the agent's chat with the whole trigger, or what it was and what it would
  be for a change. Pausing or resuming one counts as a change.
- **Approve** saves it. For a new webhook, the URL is shown to you once; the agent never gets it.
- **Reject** saves nothing. Add a reason if you like: the agent is told either way, and should not ask for
  the same change again unless you ask it to.
- Requests wait as long as it takes. A newer request about the same trigger replaces the pending one, and
  the agent can withdraw its own. If someone changes the trigger meanwhile, approving fails and changes
  nothing, and the agent can ask again.
- Members see the requests; only owners decide. Changes you make yourself in the panel need no approval.

## Running one by hand

**Run now** (**Check now** for a watch) in the panel, or `POST /api/v1/triggers/{id}/run`, fires a
trigger immediately, which is handy while writing its message.
