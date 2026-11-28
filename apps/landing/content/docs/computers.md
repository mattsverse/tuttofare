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
| `browser_navigate`, `browser_snapshot`, `browser_click`, `browser_type`, `browser_press`, `browser_select`, `browser_scroll`, `browser_tabs`, `browser_wait`, `browser_dialog`, `browser_screenshot` | Drive the Chromium on the computer's screen from the page's accessibility snapshot, where elements carry refs like `e12`. You can watch it, and take over the same window. Sign-ins are kept. Docker's `tuttofare-desktop` computers only, for now. |
| `desktop_screenshot`, `desktop_click`, `desktop_type`, `desktop_key`, `desktop_scroll`, `desktop_drag` | Use the whole screen by screenshots (at most 1280 pixels wide) and coordinates, for other programs, dialogs and file pickers. Only for models that can see images. |
| `request_takeover` | Asks a person to take over the screen for what only they can do, such as a sign-in, a captcha or a one-time code. Waits up to an hour. Only for agents you made whose computer has a screen. |
| `propose_skill` | After you show the agent a task (see [Teach](#teach)), it writes the task up as a draft skill for you to edit and save. |

## Screen

Open the computer from the agent's panel to see its desktop. It opens **view-only**. Programs the agent
starts with `computer_run` appear there.

**Take control** gives you the keyboard and mouse. One person has control at a time, and everyone watching
sees who. Meanwhile the agent's screen tools wait, for up to 15 minutes. **Hand back** returns the computer to the agent, with an optional note for it. Control also ends
when you close the screen, or after 10 minutes without input. On boat.dev, where the page cannot see what
you type in boat's viewer, moving the pointer into the screen or clicking into it counts as input.

When the agent asks you to take over, its request appears in the conversation. **Take control** opens the
screen in control, **Done** hands the computer back with your note, and **Decline** tells the agent to find
another way.

On Docker, the server drops input from anyone without control. boat.dev's viewer has no view-only mode, so
the page covers it until you take control. That prevents slips, but it does not stop a member who means to
get around it.

## Teach

Show the agent how you do a task, and it learns it as a [skill](/docs/skills). Open the screen and choose
**Teach**, say what the task achieves, and do it. Teach needs a `tuttofare-desktop` computer on Docker, an
agent you made that is running, and a model that can see images.

While you record, the screen, your clicks, your keys and the windows you use are recorded. **Pause** stops
the recording for a moment: nothing you do and nothing on screen meanwhile is kept. What you type into a password, one-time-code or card field of the agent's
browser is left out; for other secrets, use **Type unrecorded**, which types the text for you where the
focus is. The agent sees ‹protected› or ‹redacted› in their place. Frames taken afterwards have that
field blacked out wherever it has moved, or are left out when it cannot be found. Teach is made for tasks in the
agent's browser: typing anywhere else, in a terminal for example, is treated as a secret, and no frames
are kept from then on. This is best effort: anything visible on screen, such as a code shown in an
email, appears in the frames, so pause first.

**Stop and send** hands the computer back and sends the agent the log of what you did, with up to 30
frames from the recording. Nothing of the recording stays on the computer. The agent answers in the
conversation with a draft skill, written by what is on screen rather than by coordinates, with
`{{placeholders}}` for values that change. Edit it, then **Save skill**: it is saved as yours and turned on
for the agent. **Test** asks the agent to do the task with it, and **Add to routine** runs it on a
schedule. Discarding the recording, handing the computer back or closing the screen while recording
throws the recording away.

## Docker

Each computer is a container `tuttofare-computer-<id>` with `/root` on its own volume. Sleep stops the
container; wake starts it.

- The default image, `tuttofare-desktop`, has an Xfce desktop (1280×800) with Chromium (the agent's browser)
  and Firefox ESR. Tuttofare builds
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
