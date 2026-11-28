---
title: Computers
description: "Give an agent a Linux box of its own on Docker or boat.dev, and watch or drive its screen."
group: Use
order: 4
---

An agent can have one computer. Set it up from the agent's panel. Owners choose which providers the space
offers, and its default, in **Settings → Computers**.

## How a computer behaves

- **It starts asleep.** Nothing exists on the provider until the computer is first used.
- **Using it wakes it**, creating the box when it is missing.
- **It sleeps when idle**, after `auto_sleep_minutes` without use (default 15, 0 for never). Sleeping
  stops programs and keeps files.
- You can wake it and put it to sleep by hand from the panel.

Adding or removing a computer restarts a running agent, so its tools change.

## Agent tools

| Tool | What it does |
| --- | --- |
| `computer_run` | Runs a command as root in `/root`, with bash when the image has it. Default timeout 120 s, up to 30 min; each output keeps its last 64 KiB. |
| `computer_read_file`, `computer_write_file` | Reads and writes files on the box. |
| `computer_sleep` | Puts the box to sleep when the agent is done. |

## Screen

Open the computer from the agent's panel to see its desktop. It opens **view-only**; **Take control**
sends your keyboard and mouse. Programs the agent starts with `computer_run` appear there.

## Docker

Each computer is a container `tuttofare-computer-<id>` with `/root` on its own volume. Sleep stops the
container; wake starts it.

- The default image, `tuttofare-desktop`, has an Xfce desktop (1280×800) with Firefox ESR. Tuttofare builds
  it the first time a computer needs it; the first build downloads about 1.3 GB.
- Any other image, such as `ubuntu:24.04`, works too, without a screen.
- The screen is VNC over a WebSocket bridged through the provider's exec, so no port is published and
  Tuttofare's sign-in is the only way in.

The server needs the `docker` command and access to an engine. To run it inside the Tuttofare container,
see [Docker computers from inside the container](/docs/docker#docker-computers-from-inside-the-container).

> [!WARNING]
> Containers get Docker's default isolation and network access. Treat an agent's computer as trusted with
> whatever the engine can reach.

## boat.dev

[boat](https://boat.dev) runs each computer as a full Ubuntu VM on the space's own boat account, with its
own desktop stream. An owner connects the account in **Settings → Computers**, by pasting an API key or by
signing in.

Sleep is a boat stop: the disk is kept as a snapshot for at least 14 days. Delete removes the sandbox and its
snapshots. The image is `ubuntu` (boat's desktop image) or the name of a saved snapshot.

### Offering "Sign in with boat.dev"

Register an OAuth app with boat and give the server its client:

```sh
boat app create "Tuttofare" \
  --redirect-uri https://agents.example.com/api/v1/computer-providers/oauth/callback
```

```sh
TUTTOFARE_BOAT_CLIENT_ID=boatapp_…
TUTTOFARE_BOAT_CLIENT_SECRET=…
```

Server apps need an `https` origin. For local development, make the app with `--no-secret`, leave the
secret unset, and open Tuttofare at `http://localhost:<port>`: boat only allows `http` redirects to
`localhost`. Without a client ID, owners paste an API key instead.

Sign in from one space per boat account: a second sign-in of the same account from another space may end
the first one's connection. Other spaces can use an API key of that account.
