# Tuttofare

Run persistent agents. One Rust binary serves the API and the embedded web app.

## Layout

| Path | What |
| --- | --- |
| `apps/server` | Rust server (axum, utoipa, sqlx). Binary: `tuttofare`. |
| `apps/server/migrations/{sqlite,postgres}` | One migration per backend, same file name in both. |
| `apps/web` | Vite + React 19 app (react-router, TanStack Query, TanStack AI, Tailwind v4, shadcn/ui on Base UI). Its chat follows each agent's durable AG-UI stream with `@durable-streams/client` and TanStack AI (`src/lib/agent-connection.ts`). |
| `apps/landing` | The public site and documentation: TanStack Start, prerendered to static HTML (`just landing`, `just build-landing` → `apps/landing/dist/client`), served by a Cloudflare Worker's static assets (`wrangler.jsonc`). Each release deploys it to tuttofare.dev (`.github/workflows/landing.yml`); label a pull request `preview` for a preview URL. Docs are Markdown in `apps/landing/content/docs`, loaded with [content-collections](https://www.content-collections.dev) (`content-collections.ts`): front matter sets the title, description, sidebar group and order. |
| `packages/api` | `@tuttofare/api`: the typed client generated from the server's OpenAPI document. |

## Develop

Tools come from `mise.toml` (`mise install`): Rust, bun, just, lefthook, cocogitto.

```sh
just setup        # bun install (+ lefthook install once this is a git repo)
just dev          # API on 127.0.0.1:8787, web on http://127.0.0.1:8888
```

The first start with an empty database prints a one-time setup link (`/setup?token=…`). Open it to create
the admin account.

SQLite (`data/tuttofare.db`) is the default. For Postgres:

```sh
just dev-postgres   # TUTTOFARE_POSTGRES_PORT=55432 if 5432 is taken
TUTTOFARE_DATABASE_URL=postgres://tuttofare:tuttofare@127.0.0.1:5432/tuttofare just dev
```

## API changes

Routes are declared with `#[utoipa::path]` and registered through `utoipa_axum::routes!`, so the OpenAPI
document always matches what the server serves. After changing a route or a schema:

```sh
just api          # writes packages/api/src/generated (openapi.json, types, sdk, TanStack Query options)
```

The web app imports everything from `@tuttofare/api`, for example
`useQuery(listSessionsOptions())` or `useMutation(loginMutation())`. `just api-check` fails when the
committed client is stale.

## Auth

- Email + password (Argon2id). First-run setup is guarded by a one-time token printed at start.
- Passkeys (WebAuthn, `webauthn-rs`), added from the profile once signed in. Sign-in uses discoverable
  credentials, so the login page offers them in the email field's autofill and behind a button; the
  passkey's user handle is the user id. Ceremony state lives in memory for five minutes
  (`apps/server/src/auth/passkeys.rs`). Passkeys are off unless `TUTTOFARE_ORIGIN` is on a domain name
  (browsers refuse IP addresses): run `TUTTOFARE_ORIGIN=http://localhost:8888 just dev` to try them.
- Server-side sessions: the database stores only the SHA-256 of each 32-byte token.
- Browsers get an `HttpOnly; SameSite=Lax` cookie (`__Host-` and `Secure` when the origin is `https://`).
  Scripts log in with `"delivery": "token"` and send `Authorization: Bearer <token>`.
- Writes carrying a foreign `Origin` header are refused.
- Handlers require sign-in by taking a `CurrentUser` argument.
- New accounts come from invite links (`POST /api/v1/auth/sign-up` with the link's token); the first admin
  from setup.

## Spaces

A space (`apps/server/src/spaces.rs`) owns agents, connectors, secrets, custom providers and the computer
settings. People belong to spaces as an `owner` or a `member`:

- **Members** make, run and talk to the space's agents, and turn its connectors on for them. **Owners** also
  manage its connectors (one OAuth sign-in serves the whole space), secrets, model providers, computer
  providers, members and invites. A space always keeps at least one owner.
- **Isolation:** a space someone does not belong to, and everything in it, answers 404. Agents only see and
  message agents of their own space (`list_agents`, `send_message`), and only use its connectors.
- **Routes:** collections live under the space (`/api/v1/spaces/{space_id}/agents`, `…/connectors`,
  `…/secrets`, `…/providers`, `…/custom-providers`, `…/computer-providers`, `…/agents/events`); items keep
  their global ids (`/api/v1/agents/{id}`, `/api/v1/connectors/{id}`, …) and check the space they are in. The
  web app's pages are under `/s/:spaceId`; links without a space open in the last one used.
- **Invites:** `POST /api/v1/spaces/{space_id}/invites` makes a one-time link (`/invite?token=…`, 7 days,
  only its SHA-256 is stored) with a role. Someone signed in accepts it with `POST /api/v1/invites/accept`;
  anyone else signs up with it. The setup account gets a space called Personal.
- Deleting a space needs its agents deleted first, so their processes and computers go with them.
- Values encrypted with a space bound as associated data (secrets, connector credentials, secret manager credentials) use
  the space id. The migration to spaces gave each person's personal space their user id, so data from before
  still decrypts.

## Agent runtime

Agents run on [pi](https://github.com/earendil-works/pi), one `pi --mode rpc` child process per agent
(`apps/server/src/runtime`). The release is pinned in `runtime/install.rs` (`PI_VERSION` plus a SHA-256
per platform). `serve` downloads it in the background into `data/runtimes/pi/<version>/` on first start;
the Docker image installs it at build time with `tuttofare install-pi`. Set `TUTTOFARE_PI_BIN` to use
another pi executable.

Each process gets a cleared environment (only `PATH`, `LANG`, `LC_ALL`, `TZ`, `TMPDIR`), its own `HOME`,
and `PI_OFFLINE=1`. To upgrade pi, run `just pi-checksums <version>`, paste the table into
`install.rs`, bump `PI_VERSION`, and run `cargo test -p tuttofare-server -- --ignored real_pi`.

## Agents and secrets

An agent is a row in `agents` plus a pi process kept by `agents::Supervisor`:

- Files live in `<data-dir>/agents/<id>/`: `home` (pi settings, `instructions.md`), `work` (its working
  directory), `sessions` (history; pi starts with `--continue`, so a restart resumes the conversation) and
  `memories.db`.
- `desired_state` survives restarts: `serve` resumes every running agent once it has bound its port, and
  stops them (without changing the desired state) on shutdown. A pi that exits on its own restarts with
  backoff (1 s doubling to 60 s); `status.last_error` says why.
- `GET /api/v1/agents/{id}/events` streams the conversation as [AG-UI](https://docs.ag-ui.com) events
  (`apps/server/src/agents/agui.rs`, built on the [`ag-ui`](https://crates.io/crates/ag-ui) crate's types): a
  `MESSAGES_SNAPSHOT`, then live runs. It is a [Durable Streams](https://durablestreams.com) JSON stream
  (`apps/server/src/agents/stream.rs`, read side only): every response carries `Stream-Next-Offset`, and a
  reader that comes back with it (`?offset=…`, plus `live=sse` or `live=long-poll` to follow) gets only
  what it missed, across reconnects and server restarts. The events are kept in `agent_events`; each
  snapshot replaces the events before it, so an offset older than the one just before the latest snapshot
  is gone (`410`): the reader drops the runs and questions it follows and reads from the start. The run
  that goes on after an answered question names the paused run as its `parentRunId`, a question that goes
  away unanswered ends its run, and runs a crashed server left open end when the next one starts, so
  replayed runs and questions never stay pending. A send's `run_id` and
  `message_id` become the run's and pi's copy of the message, so a client sees its own ids; runs started
  by triggers get new ids. Each run ends with a fresh snapshot of pi's history. `GET
  /api/v1/spaces/{space_id}/agents/events` streams the status of every agent of the space (the web app's
  sidebar) over the same protocol (`apps/server/src/agents/statuses.rs`, sharing `stream/http.rs` through its
  `Source` trait). It lives in memory and keeps only each agent's latest item, a status or `removed`;
  offsets start with the server's start time, so one from an earlier run is gone (`410`) and the reader
  refetches the agents and reads from the start.
- Questions: dialogs pi opens (`select`, `confirm`, `input`, `editor`) wait for a person. They end the
  AG-UI run with an `interrupt` outcome and show up in `status.pending_input` until answered with `POST /api/v1/agents/{id}/input/{request_id}`, the run
  settles, or pi's own `timeout` passes. Every agent gets an `ask_user` tool for this (a pi extension
  written to `home/.pi/agent/extensions/tuttofare-ask-user.ts` at each start, from
  `apps/server/src/agents/ask_user.ts`). With a `type` (`confirm`, `choice`, `multi_choice`, `text`), its
  question is an `editor` dialog titled `tuttofare:ask` that the supervisor shows as a typed question
  (`agents/ask.rs`; `status.pending_input` marks it with `ask`, and answers add `selected` and `note`), checks the answer against, and answers
  with JSON (`{"answer": …}` or `{"selected": […]}`, plus `note`). With `questions` (1 to 10 typed questions,
  instead of `question`) it asks them as one form: `status.pending_input` holds one request of kind `form` with
  the `questions`, answered with `answers` (one per question, in order), and the agent gets `{"answers": […]}`,
  or `{"cancelled": true}` when dismissed. Each request has `asked_at`. `status.settled_at` is when the agent last finished work.
- Profiles: each agent has a `description` and a [DiceBear](https://www.dicebear.com) `avatar` (a style
  from `AvatarStyle` and a seed). The web app draws avatars itself with `@dicebear/core`, loading each style
  on demand; nothing is sent to DiceBear's servers.
- Self-management: every agent also gets `get_profile`, `set_description`, `set_avatar`, `list_triggers`,
  `create_`/`update_`/`delete_` `schedule`, `watch` and `webhook`, `list_approvals` and `withdraw_approval`
  (`apps/server/src/agents/tools.ts`, written as `tuttofare-tools.ts`). Each call is an `editor` dialog titled
  `tuttofare:tool` that the supervisor answers itself (`agents/tools.rs`), so it needs no network access or
  credentials and reaches only that agent's own row and triggers.
- Approvals (`apps/server/src/approvals.rs`): the trigger tools save nothing. Each checks the change, stores it
  as a pending request (`approvals` table; pausing or resuming counts as a change) and answers at once with
  `pending_approval` and its id. An owner of the space approves or rejects it from the agent's chat (`GET
  /api/v1/spaces/{space_id}/approvals`, `POST /api/v1/approvals/{id}/approve` or `…/reject` with an optional
  reason); it shows the whole definition, before and after for a change. Approving applies it, unless the
  trigger changed since the agent asked (then it ends as `failed`); a new webhook's URL goes only to whoever
  approved. The agent is told the decision as a message headed `[approval <id> <status>]` (stored with the decision; a queued one counts once the agent's conversation has it; retried
  whenever the agent's process starts running; `list_approvals` shows them too). Requests never expire; a newer request of the agent about the same
  trigger (or a new one of the same name) replaces its pending one, and `withdraw_approval` takes one back.
  Changes people make themselves need none. Another kind of change plugs in as an `ApprovalKind` with its own
  apply code (`triggers/approval.rs` is the first).
- Agent messages: `list_agents` shows the other agents of the same space (id, name, description, running), and
  `send_message` (`to`: an id or exact name) delivers a prompt headed `[message from agent "<name>" (<id>)…]`
  through the same path as triggers. A reply is a new `send_message`; stopped agents are refused.
- Skills (`apps/server/src/skills.rs`): [Agent Skills](https://agentskills.io/specification) kept per space
  (`/api/v1/spaces/{space_id}/skills`, any member) and turned on per agent (`PUT /api/v1/agents/{id}/skills`).
  Agents get `list_skills`, `save_skill` and `delete_skill`; a skill an agent saves records it in
  `created_by_agent_id`, is turned on for it, and is the only kind it may change or delete. Each save or delete
  waits for a person to approve it. Each agent's skills
  are written to `home/.pi/agent/skills/<name>/SKILL.md` (Tuttofare owns that directory) at launch and on every
  change. A running agent then gets `/tuttofare-reload`, a command from `skills/extension.ts` (written as
  `tuttofare-skills.ts`) that reloads pi's resources, after the current run if busy, so skills never restart
  an agent. Sub-agents get their parent's skills and cannot save any.
- Skill confirmations: before pi reads a skill's `SKILL.md` (how it loads one), the same extension asks
  Tuttofare (`request_skill_use`), which asks a person in the agent's conversation: Allow (this run), Always
  allow (sets `always_allowed_at`; every agent then uses it without asking, until someone picks "Ask before use"
  in Settings → Skills) or Deny. A sub-agent asks in its own conversation, and its parent's sub-agent tray
  marks it as needing input. These
  questions, like the save and delete approvals, are Tuttofare's own (`Supervisor::ask_person`): they sit in
  `status.pending_input` and are answered with the usual input endpoint, and the run waits until someone
  answers. Stopping the run (`/abort`) withdraws them as denials, since pi cannot stop while one is open. A model that reads the file another way, such as with `bash`, is not stopped.
- Memories (`apps/server/src/memories.rs`): each agent keeps its own SQLite file, `memories.db`, whatever
  the main database, with its own migrations (`migrations/memories`, no Postgres twin) and an FTS5 index.
  Top-level agents get `remember`, `recall`, `update_memory` and `forget`; `system_prompt` appends all their
  pinned memories (at most 8 KiB of prompt together, checked on save) and up to
  20 latest (within 8 KiB) at each start. People read them (`GET /api/v1/agents/{id}/memories`,
  `?query=` searches) but cannot change them. Reading never creates the file; deleting the agent closes it for good (later calls fail rather than
  reopen it) and removes it.
- Sub-agents (`agents/subagents.rs`): an agent can start helpers for work that would block it.
  `spawn_subagent` (task, prompt, optional name and model) creates an agent row with a `parent_id`
  and returns at once; `list_subagents`, `message_subagent` (`urgent` steers: pi reads it after the
  current step) and `stop_subagent` follow up. A sub-agent shares the working directory and computer
  of the agent at the top of its tree (unless on a separate computer, below), gets its parent's instructions, connectors and skills, and has
  only the computer tools, `message_parent` and `ask_user`: no self-management, no messages to other agents.
  Its `ask_user` questions go to the person directly: the web app shows them in the parent's conversation,
  labelled with the sub-agent's name, and answers them on the sub-agent; `list_subagents` tells the parent it is
  `waiting_for_person`. They never time out; stopping the sub-agent withdraws them. Its model is the one
  `spawn_subagent` names, else the parent's `subagent_model` (set in its settings; applies to later
  spawns only), else the parent's own. An unavailable `subagent_model` falls back to the parent's
  model: the spawn result carries a `warning`, and the sub-agent's first message is headed `[model
  fallback: <warning>]`. Each time it settles, its last
  message is stored as `subtask.result` and delivered to the parent headed `[sub-agent "<name>"
  (<id>) finished: <task>]`. Sub-agents idle for 10 minutes stop; a message from the parent starts
  them again with their conversation. Done ones are deleted 10 minutes after their report unless
  given new work (a sweep every minute); failed and cancelled ones stay until cleared. `max_subagents` (default 5, 0 to 20, 0 turns the tools off)
  caps how many run at once. Sub-agents are left out of `GET /spaces/{space_id}/agents` and `list_agents`; `GET
  /agents/{id}/subagents` lists them, `DELETE` there clears those not working. Stopping or deleting
  an agent does the same to its sub-agents. Only one level is allowed (`MAX_DEPTH`); the rest walks
  `parent_id`, so deeper trees need no other change.
- Separate computers (`agents/subagents/outputs.rs`): `spawn_subagent` with `computer: "separate"`
  (default `"shared"`, stored in `agents.computer`) gives the sub-agent a fresh computer like the
  parent's (same provider, image and auto-sleep; without one, the space's default provider and
  image) and an empty working directory of its own. pi starts with `--no-builtin-tools`, so it works
  only through Tuttofare's tools (the computer tools, connectors, `message_parent`) and cannot reach
  the parent's files on the server; skills, which pi reads with its own tools, are unavailable to it.
  Its page shows its computer. Each report copies `/root/outputs` on its computer (plain files and
  folders only, 64 MiB at most) to the parent's working directory at `subagents/<name>-<short id>/`,
  replacing the earlier copy, and the report says where or why not. A report of a run that settled
  before the parent's next message still reaches the parent but does not mark that newer work done
  (`task_assigned_at`), and one stopped meanwhile is dropped. The computer is deleted with the
  sub-agent: failed ones are swept like done ones, a pi that exits mid-task fails it instead of
  resuming, stopped ones keep theirs until cleared, and deleting the parent deletes them. When the
  box cannot be removed, the sub-agent stays (deleting it directly answers 503) and the next sweep
  tries again. At most 3 per parent at once
  (`MAX_SEPARATE_COMPUTERS`, stopped ones included); spawning another is refused.
- Secrets (`/api/v1/spaces/{space_id}/secrets`, owners only) are per-space environment variables, such as
  `ANTHROPIC_API_KEY`, given to that space's agents at start. Agents and routes reach them through
  `secrets::Secrets`, which reads the space's one source:
  - **Local** (no `secret_sources` row): the `secrets` table, encrypted with XChaCha20-Poly1305 under
    `TUTTOFARE_SECRET_KEY` or `<data-dir>/secret.key` (created on first start; back it up). Values are
    write-only.
  - **Infisical** (`PUT /api/v1/spaces/{space_id}/secret-source`, `secrets/infisical.rs`): one project,
    environment and folder, read as a Universal Auth machine identity whose client secret is stored encrypted.
    Read-only: putting or deleting a secret answers `409 read_only_secret_source`. Connecting checks the
    settings by reading the folder, deletes the space's local secrets, and restarts its running agents, as
    disconnecting does. Each launch reads the folder again (the access token is cached in memory); when
    Infisical cannot be read the agent goes to backoff with the reason rather than starting without its
    secrets. Names `validate_name` refuses, and values hidden from the identity, are left out and listed as
    `skipped`. Another manager is another `source::External` variant.
  `BOAT_API_KEY` and `BOAT_OAUTH` (a boat sign-in's tokens) are the exceptions: they always stay in the
  `secrets` table (`secrets::local`), managed in Settings → Computers rather than the secrets API, which
  hides and refuses them, and they are never given to agents (`secrets::SERVER_ONLY`).
- One server per data directory (`<data-dir>/tuttofare.lock`). Running several servers against one
  Postgres database is not supported yet: each would start every agent.

Tests use `apps/server/tests/fixtures/fake-pi` in place of pi.

## Providers

Agents pick a model as `provider/model` from `GET /api/v1/providers` (`apps/server/src/providers`):

- **Built-in:** pi's API-key providers, pinned per pi release in `runtime/catalog.rs` (variable, name, pi
  provider ids; OAuth-only and multi-variable providers are left out). Connecting one stores the key as the
  space's secret of that name, such as `ANTHROPIC_API_KEY` (with Infisical, the secret is added there). Models come from pi itself: one throwaway
  `pi --mode rpc` with placeholder keys answers `get_available_models` offline, cached per server run.
  An owner can send one to another base URL (`PUT /api/v1/spaces/{space_id}/providers/{provider}`,
  `{"base_url": …}`, `null` clears it; stored per pi provider id in `builtin_provider_settings`), such as a
  proxy or gateway that speaks the provider's own API. It goes into `models.json` as
  `{"providers": {"anthropic": {"baseUrl": …}}}`, which pi applies to its built-in provider, so its API,
  models and capabilities (images included) stay; pi ignores variables like `ANTHROPIC_BASE_URL`.
  Deleting the provider's key secret (disconnecting it) clears its base URLs.
- **OpenAI-compatible endpoints** (`/api/v1/custom-providers`): name, id, base URL, optionally the name of
  the space's secret that holds the key (`api_key_secret`, so it comes from the space's secret source), and
  a model list (`probe` reads `GET {base_url}/models`). At launch every endpoint of the space is written
  to the agent's `~/.pi/agent/models.json` (Tuttofare owns that file, and writes it only when the space has
  endpoints or base URLs); keys go in as
  `TUTTOFARE_PROVIDER_KEY_<ID>` variables, and keyless endpoints get the placeholder `not-needed`, since pi
  requires one. An agent on an endpoint whose key secret is missing does not start (backoff with the reason);
  other endpoints in its `models.json` get the placeholder.
- Creating or switching an agent to a built-in provider without its key, or to an unknown provider, is
  refused. Endpoints in use cannot be deleted; editing one, or changing a built-in provider's base URL,
  restarts the running agents that use it.

When bumping pi, `cargo test -p tuttofare-server -- --ignored real_pi` also checks the provider table.

## Computers

An agent can have one computer: a Linux box of its own (`apps/server/src/computers`), set up from the
agent's panel or `POST /api/v1/agents/{id}/computer`.

- **Choosing a provider:** Settings → Computers (`/api/v1/spaces/{space_id}/computer-providers`) lists each
  provider, whether it works for the space, and its default. `PUT …/computer-providers/default` sets the
  default (stored in `spaces.computer_provider`); while it is not available, the first available provider is
  the default. Providers on the space's own account (boat.dev; `connection` is `missing`, `api_key` or
  `signed_in`) are connected with an API key (`PUT /computer-providers/{kind}/key`, which checks the key
  with the provider before storing it) or, where `sign_in` is true, by signing in (`POST
  /computer-providers/{kind}/sign-in`). Either one replaces the other. `DELETE
  /computer-providers/{kind}/connection` forgets whichever it is. Creating a computer without `provider`
  uses the default.
- **Lifecycle:** a computer starts asleep and nothing exists on the provider until it first wakes. Using it
  wakes it (creating the box when missing); a sweep every 30 s puts boxes to sleep after
  `auto_sleep_minutes` without use (default 15; 0 never). Sleeping stops running programs and keeps files.
  People can also wake and sleep it by hand (`/computer/wake`, `/computer/sleep`).
- **Agent tools:** agents with a computer get `computer_run`, `computer_read_file`, `computer_write_file`
  and `computer_sleep` (`computers/computer.ts`, written as `tuttofare-computer.ts`), answered by the
  supervisor over the same dialog bridge as the self-management tools. Commands run as root in `/root`,
  with bash when the image has it, under coreutils `timeout` (default 120 s, at most 30 min); each output
  stream keeps its last 64 KiB. pi's built-in tools still work in the agent's `work` directory on the server.
  Adding or deleting a computer restarts a running agent so its tools change.
- **Screen tools:** agents whose computer is on Docker's `tuttofare-desktop` image (the only one that ships
  their helper so far; boat.dev computers have none yet) also get browser and desktop tools
  (`computers/screen.ts`, written as `tuttofare-screen.ts`): `browser_navigate`, `browser_snapshot`,
  `browser_click`, `browser_type`, `browser_press`, `browser_select`, `browser_scroll`, `browser_tabs`,
  `browser_wait`, `browser_dialog` (JavaScript alerts, confirms and prompts stay open for it) and
  `browser_screenshot`, and `desktop_screenshot`, `desktop_click`, `desktop_type`,
  `desktop_key`, `desktop_scroll` and `desktop_drag`. Each is one `screen` call that waits while a person has
  control (up to 15 minutes; a run stopped meanwhile drops it), then runs `tuttofare-drive` in the box
  through the provider's exec. That helper (`computers/desktop/drive.mjs`) drives a visible Chromium with
  Playwright (pinned in the Dockerfile) from a daemon it starts on first use, so element refs from the
  page's accessibility snapshot (`[ref=e12]`) last between calls; the profile in
  `/root/.config/tuttofare-browser` keeps sign-ins. Desktop actions use `xdotool`, screenshots `ffmpeg`, at
  most 1280 pixels wide, with coordinates in screenshot pixels. Models that cannot see images (per pi's
  catalog; models of OpenAI-compatible endpoints count as text only) get no screenshot or desktop tools:
  `TUTTOFARE_SCREEN_IMAGES` tells the extension, and the server refuses them too.
- **Screen:** each computer's `screen` says how it is shown: `vnc` (Docker) or `embed` (boat.dev).
  Docker computers on the `tuttofare-desktop` image have a desktop (Xfce on Xvfb, 1280×800, with
  Chromium for the agent and Firefox ESR) that people can watch and take over from the agent's panel. `GET
  /api/v1/agents/{id}/computer/screen` is a WebSocket carrying VNC, which the web app shows with
  [noVNC](https://github.com/novnc/noVNC). Inside the box x11vnc listens on localhost only, and each viewer is
  bridged to it with `tuttofare-screen` (socat) over the provider's exec, so no port is published and
  Tuttofare's sign-in is the only way in. The socket refuses foreign `Origin`s, wakes the box, and keeps it
  awake while open. GUI programs the agent starts with `computer_run` show up on the screen (`DISPLAY=:0`).
- **Control:** the screen opens view-only. One person at a time takes control (`POST
  /api/v1/agents/{id}/computer/control`, `computers/control.rs`), and everyone sees who has it in
  `status.control`. It lasts while their page renews it (at least every minute) and until 10 minutes pass
  without input, or until they hand it back (`POST …/computer/control/release`, with an optional note for
  the agent). Control lives in memory, so a server restart hands every computer back. On Docker the server
  enforces it: the screen socket reads the viewer's VNC messages (`computers/rfb.rs`) and drops keyboard,
  mouse, clipboard and resize input from anyone without control, and closes on messages it cannot read.
  boat's viewer has no view-only mode, so there the web app covers the frame until the person takes control:
  that guards against slips, not against a member who means to get around it. Nor can the page see input
  inside boat's viewer, so there the screen counts as used when the pointer enters it or it gets the focus.
  A renewal (`"renew": true`) only keeps control: after a handback or a lapse it answers 409
  `control_lapsed`. A run that settles (an abort) or a pi that exits withdraws its takeover requests. Sub-agents share the control
  of their top agent's computer.
- **Takeovers:** agents a person made whose computer has a screen (boat.dev, or Docker's
  `tuttofare-desktop`) also get `request_takeover` (`computers/takeover.ts`), for what only a person can do
  on screen: sign-ins, captchas, one-time codes. The request shows in `status.pending_input` as a `takeover`
  and waits up to an hour. Handing back control answers it with the note; answering it with a `value`
  (which also hands back control) does the same, and dismissing it declines.
- **Teach:** a person shows the agent a task on its screen, and the agent writes it up as a skill
  (`computers/teach.rs`). Only for agents a person made, on Docker's `tuttofare-desktop`, with a model that
  sees images and a running agent (`teach` in `GET …/computer` says whether, and why not). `POST
  …/computer/teach` with the task's outcome takes control and starts the recorder
  (`computers/desktop/record.mjs`, run by `tuttofare-drive`): `ffmpeg` frames at 2 fps in a ring in
  `/dev/shm`, clicks and keys from `xinput test-xi2`, window titles, and the element under each click in the
  agent's Chromium. Typing into a password, one-time-code or card field there (found through frames and
  shadow roots, by `type` and `autocomplete` tokens) is left out, as is `…/teach/type` (typed with `xdotool`
  while the recorder ignores keys); typing whose field cannot be checked counts as secret. Such fields are
  marked in the page (`data-tuttofare-secret`), as are password, one-time-code and card fields holding
  anything, however it got there (pasted, filled in); a marked field, and any focused element other than a
  plain field, editable text, a button, a link or a menu (it may hide a field in a closed shadow root;
  Chromium is asked through CDP whether the focused element hosts one); a field hosting a closed shadow root
  is covered with the whole page, as what it hides can draw anywhere, and another opaque one with everything
  inside it, stays secret; a marked field also gets `autocomplete="off"`, so Chromium neither keeps its
  value nor offers it again under the field. The field is checked again after each key, and typing whose
  page moved the focus meanwhile (one-time-code boxes that advance by themselves) counts as secret; pastes
  (Ctrl+V, Shift+Insert, the middle button, a menu after a right click, and any other the pages report
  through a `paste` listener) get their destination checked too, and frames are withheld from a paste the
  page spread over fields by moving the focus. While the browser is open, the recorder samples where the
  marked fields of every tab and window are four times a second (`browser_secret_boxes`, in screen pixels
  with the page's zoom accounted for), and each kept frame covers every place they had from a sample before
  its capture to one after, and the way each moved between two samples; a frame is left out when the samples
  do not span it, or when a page with a secret sits in its window behind more than toolbars (a side panel,
  docked DevTools). Only the agent's Chromium can be inspected: typing anywhere else (a terminal, another
  program), into a tab that cannot be told apart from another of the same title, or into a field that cannot
  be checked counts as secret, and from it on no frame is kept. Typing into Chromium's own address bar is
  logged. Clicks never read out the text of a marked field, or of the page as a whole. `…/teach/pause` stops
  the log, and no frame captured while paused or typing protected text (nor in the second after) is kept.
  `…/teach/stop` hands the screen back and sends the agent one prompt (`prompt` with `images`): the log and
  at most 30 frames (taken just before clicks, Enter and window changes; clicks marked with a red box).
  Nothing of the recording stays in the box after it ends; control that ends any other way (handed back,
  lapsed, the computer deleted) throws it away. Each session's recording has an id that every recorder
  action carries, so a late discard never reaches a newer recording (ids grow with time, and the box refuses
  a start older than the newest id it saw), and a stopping session blocks a new one until it is handed back;
  a stop may name its session (`teach.id`), so a page's late cleanup never stops a newer one. The recorder
  lives on a 90-second lease that the person's control renewals extend, so after a restart of Tuttofare it
  throws the recording away by itself. The `record_*` actions take turns through a lock directory in the
  box. The agent answers with `propose_skill` (`computers/teach.ts`), which adds a draft to
  `status.skill_drafts` (in memory, at most 5); the person edits it and saves it (`POST
  /api/v1/agents/{id}/skill-drafts/{draft_id}/save`, as its author, turned on for the agent in the same
  transaction; the draft is claimed first, and put back if saving fails) or discards it. A desktop made
  before Teach has no recorder: starting answers 409 `teach_unavailable`, telling the person to make a new
  computer.
- **Providers:** people choose one per computer. `GET /api/v1/spaces/{space_id}/computer-providers` lists
  them and whether each works for the space right now, with what the image field means there (`image_hint`). A
  provider is a variant of `computers::provider::Provider` plus a module beside `docker.rs`; providers that
  act on the space's own account get its `Credentials`.
- **Docker** (the first provider) drives the `docker` command (`TUTTOFARE_DOCKER_BIN`), so it uses the
  server user's context or `DOCKER_HOST`. Each computer is a container `tuttofare-computer-<id>` from
  `TUTTOFARE_DOCKER_IMAGE` (default `tuttofare-desktop`) or an image chosen per computer, under `--init`,
  with `/root` on the named volume `tuttofare-computer-<id>-home`. `tuttofare-desktop` is built by
  Tuttofare from `computers/desktop/` (sent to `docker build` as a tar), tagged with the hash of those
  files, as soon as a computer asks for it; the first build downloads about 1.3 GB. Any other image (such as
  `ubuntu:24.04`) runs `sleep infinity` and has no screen.
  Sleep is `docker stop`, wake is `docker start`. The box's handle is stored before it is made
  (boat's right after), so deleting a computer whose first start failed still removes its box. Deleting the computer or its agent removes both; any left
  behind carry the labels `tuttofare.computer` and `tuttofare.agent`. The container image of Tuttofare
  itself has no `docker` command: to use this provider there, install the CLI and mount the engine's
  socket. Containers get Docker's default isolation and network access, so treat an agent's computer as
  trusted with whatever the engine can reach.

- **boat.dev** (`computers/boat.rs`) runs each computer as a [boat](https://boat.dev) sandbox, a full
  Ubuntu VM, on the boat account of the agent's space: it is available once an owner connects that account in
  Settings → Computers, and every call (the auto-sleep sweep too) uses it. Owners paste an API key (kept as
  the space's secret `BOAT_API_KEY`) or, when the server has a boat OAuth app, sign in with boat.dev
  (`computers/boat/oauth.rs`).
  To offer the sign-in, register an app (`boat app create "Tuttofare" --redirect-uri
  <origin>/api/v1/computer-providers/oauth/callback`) and set `TUTTOFARE_BOAT_CLIENT_ID` and
  `TUTTOFARE_BOAT_CLIENT_SECRET`. Server apps need an `https` origin. For local development, make the app
  with `--no-secret`, leave the secret unset, and open Tuttofare at `http://localhost:<port>`, since boat
  only allows `http` redirects to `localhost`. Without a client ID, boat.dev asks for an API key. The sign-in
  uses PKCE and asks for `account.read`, `sandbox.read`, `sandbox.create`, `sandbox.resume`,
  `sandbox.stop`, `sandbox.delete-own`, `exec`, `desktop` and `snapshot.read` (to start from saved
  snapshots). `sandbox.delete-own` only reaches boxes the sign-in made, so computers made earlier with
  an API key cannot be deleted through it; the web app warns before switching from a key to a sign-in. A sign-in with any of them unticked is
  refused. Its tokens are kept as the space's secret `BOAT_OAUTH` and renewed a few minutes before the
  hour they last, or when boat refuses one. boat rotates refresh tokens and ends the connection when an
  old one comes back, so renewals, sign-ins, keys and sign-outs of a space run one at a time, and a
  renewal whose answer is lost or cut off is resent within the minute boat allows, waiting out
  throttling (should boat stay unreachable for that whole minute, the sign-in cannot be saved and an
  owner connects again). Renewals run as their own tasks, so a request that goes away mid-renewal
  does not stop it, and renewed tokens are saved again for a while if the database fails. A sign-in
  holds the space from its code exchange to its save, so the last one boat issued is the one kept.
  Sign in from one space per boat account: a second sign-in of the same account (from another space)
  may end the first one's connection at boat. Other spaces can use an API key of that account. Only `invalid_grant` ends
  a sign-in (an owner must connect again); throttling (honouring `Retry-After`) and outages keep it and
  back off. Tokens remember the issuer and client they came from: after the boat app changes, a space
  counts as disconnected and its old tokens are never sent anywhere. `TUTTOFARE_BOAT_OAUTH_ISSUER` changes the authorization
  server (default `https://boat.dev`), whose endpoints come from its RFC 8414 metadata. The image is `ubuntu`
  (boat's desktop image) or the name of a saved snapshot, sent as `from`. Sandboxes are created with
  `noEnv` (nothing from the boat account's environments reaches the box), no boat auto-stop (Tuttofare's
  sweep stops them; trial accounts, which require one, get 2 hours) and the labels `tuttofare.computer`
  and `tuttofare.agent`. Sleep is a boat stop (the disk is kept as a snapshot for at least 14 days), wake
  is a resume, delete removes the sandbox and its snapshots. boat runs commands as its own user from a
  shell string without standard input, so the provider quotes the argv, runs it with `sudo` as root in
  `/root`, and stages standard input in a temporary file; commands past boat's 600 s limit run detached
  and are followed on the attach stream. The screen is boat's own desktop stream: `POST
  /api/v1/agents/{id}/computer/desktop` returns a fresh URL that carries an access token and must be
  opened within 10 minutes; the web app shows it in a frame and wakes the computer every minute while it
  is open. `TUTTOFARE_BOAT_API_URL` changes the API base (default `https://boat.dev/api/v1`).

Tests use `apps/server/tests/fixtures/fake-docker` in place of docker and `tests/common/fake_boat.rs` in
place of the boat API (it runs commands with the local `sh` in a temporary home). `cargo test -p tuttofare-server --
--ignored real_docker` runs a real container.

## Connectors

Connectors are MCP servers (streamable HTTP) a space's owner adds once in Settings → Connectors and members turn on per agent
(`apps/server/src/connectors`). pi speaks MCP itself; Tuttofare keeps the credentials.

- **Agents never see credentials.** Each launch writes `~/.pi/agent/mcp.json` (Tuttofare owns it) with one
  server per connector the agent uses. Each points at `/api/v1/mcp/{id}` on this server, with
  `Authorization: Bearer ${TUTTOFARE_MCP_TOKEN}`, a token that lasts as long as that process. That endpoint
  forwards each request to the real server with the connector's credentials and streams the answer back. It
  carries MCP's own protocol for pi only, so it is not in the OpenAPI document. pi reaches it on the bound
  listen address (`0.0.0.0` becomes `127.0.0.1`).
- **Headers:** fixed headers such as `Authorization: Bearer …` or `X-API-Key`, stored encrypted like secrets.
  Only their names are returned.
- **OAuth:** "Sign in" follows the MCP authorization spec: protected resource metadata (RFC 9728), then the
  authorization server's metadata (RFC 8414 / OpenID). The client is one registered by hand (client ID,
  optional secret), else Tuttofare's client ID metadata document (`/api/v1/connectors/oauth/client.json`, only
  when the origin is `https://`), else dynamic client registration. The flow uses PKCE S256 and the `resource`
  indicator, and the browser comes back to `/api/v1/connectors/oauth/callback`; register that as the redirect
  URL for a hand-made client. Tuttofare stores the tokens encrypted and refreshes them before they expire or
  when the server refuses one, so running agents need no restart. A refused refresh asks the person to sign in
  again (`auth_error`).
- `exposure` is pi's: `codemode` (default), `deferred` or `direct`. Tools are named `mcp__<id>__<tool>`.
- Editing a connector, finishing a sign-in or changing an agent's connectors does not restart anything:
  Tuttofare rewrites the agents' `mcp.json` and sends `/tuttofare-reload` (the skills reload, which also
  reconnects pi's MCP servers), after the current run when one is going. Every launch therefore gets a
  `TUTTOFARE_MCP_TOKEN`, even with no connectors yet. "Check connection" (`POST
  /api/v1/connectors/{id}/check`) lists the server's tools.
- **Agents add connectors** (`connectors/agent_tools.rs`). Agents a person made get `search_connectors`
  (the space's connectors, then the catalog), `use_connector` (turn one of the space's on for itself; any
  member approves) and `add_connector` (a catalog entry with its inputs, or a server by hand: URL, name,
  `auth_kind`, header names; an owner approves, as on the Connectors page). Agents never pass secrets:
  password inputs are refused, and header values are never asked of them. The approval is one of
  Tuttofare's own questions (`Supervisor::ask`), whose `fields` the person fills in. These go as `fields`
  with the first option to `answerInput`, which refuses an option on an `owners_only` question from a
  member (anyone may dismiss it). An OAuth connector that is not signed in asks next with a
  `sign_in_connector_id` question: the card opens the sign-in, and the OAuth callback answers it
  (`Supervisor::signed_in`) with "Signed in", which is not one of its options, so only that callback can
  give it. The tools arrive after the agent's turn ends.
- Like custom providers, the server makes these requests itself, so a connector can reach whatever this
  server can reach.

### Catalog

Owners can also install connectors from a shared catalog (`apps/server/src/connectors/catalog.rs`): the
[`tuttofare-connectors`](https://github.com/mattsverse/tuttofare-connectors) repository, where anyone
contributes an entry by pull request.

- The server fetches the catalog's `index.json` from `TUTTOFARE_CONNECTOR_CATALOG` (`--connector-catalog`;
  default: that repository's `main` branch) and caches it for 10 minutes. When a fetch fails it keeps
  using the last catalog it got, and without one `GET /api/v1/connector-catalog` answers 503. An empty
  value turns the catalog off.
- An entry is a remote server's URL, `exposure`, authentication (`none`, `headers` or `oauth`) and the
  `inputs` an owner fills in. The inputs are a subset of JSON Schema: string properties with `title`,
  `description`, `enum`, `default`, `format` (`password` or `uri`), `minLength`, `maxLength` and
  `examples`. `{{input}}` places a value in the URL (percent-encoded unless `uri`) or in a header value.
  `password` inputs may only go in headers, so they are stored encrypted with the connector's
  credentials. Entries that break a rule or use other keywords are left out with a warning.
- `POST /api/v1/spaces/{space_id}/connectors/install` with `catalog_id` and `inputs` checks the inputs,
  fills in the templates and creates an ordinary connector, which records `catalog_id` and
  `catalog_version`. From then on it is edited like any other connector, and later catalog changes do
  not touch it.

## Triggers

Triggers message an agent without a person (`apps/server/src/triggers`), as a normal prompt that is
queued as a follow-up while the agent is busy. Each message starts with a header such as
`[schedule trigger "Digest" at …]`.

- **Schedules:** 5-field cron in an IANA time zone. Days of the week must be names (`Mon-Fri`), because
  `jiff-cron` numbers them differently from standard cron. A background task claims each due run with a
  conditional update, so it fires once. Runs missed while the server was down fire once on start, then
  the schedule continues from now.
- **Webhooks:** `POST /api/v1/hooks/{token}`, no sign-in. Only the token's SHA-256 is stored, the URL is
  shown once (rotate it with `POST /api/v1/triggers/{id}/token`), and request logs redact the path. The body
  (64 KiB max) is appended as untrusted input. Answers 503 when the agent is stopped, paused or not ready,
  so senders retry.
- Triggers never start a stopped agent; such runs are recorded as skipped in `last_result`.

## Chat apps

People talk to agents from Telegram, Discord and Slack (`apps/server/src/channels`). Each agent may have its
own bot on each platform; the server keeps one outbound connection per bot (Telegram long polling, the
Discord Gateway, Slack Socket Mode), so no public URL is needed.

- **Bots:** `PUT /api/v1/agents/{id}/channels/{kind}` (any member) takes the bot's token (Slack also an
  app-level `xapp-` token), checks it with the platform, and stores it encrypted with the agent's space. A bot
  (`bot_id`) answers for one agent. `GET …/channels` lists them with their connection `state`; bots reconnect
  with backoff (1 s doubling to 60 s). Only direct messages are read. Deleting an agent disconnects its bots.
- **People:** bots only answer accounts linked to a Tuttofare user (`chat_accounts`, one per person and
  platform). `POST /api/v1/chat-accounts/link-code` makes a one-time code (10 minutes, only its SHA-256 is
  stored) that the person sends any agent's bot: `/start XXXXXXXX` (Telegram's deep link), `link XXXX-XXXX`,
  or the code as shown. Each person picks the agents that may answer them (`PUT /agents/{id}/chat-pick`,
  `chat_picks`); linking through a bot picks its agent. Strangers, people outside the agent's space and
  people who did not pick it get told what to do, and nothing reaches the agent.
- **Messages** go through `triggers::deliver`, headed `[telegram message from <name> <email>, ref <id>]`.
  When the agent settles (`Supervisor::watch_settled`), the last assistant text after that user message in
  pi's history goes back to the chat, split to the platform's limit. Messages still queued wait for a later
  settle (up to an hour). Questions the agent asks meanwhile are pointed out in the chat with a link to the
  web app, where they are answered.
- `TUTTOFARE_TELEGRAM_API_URL`, `TUTTOFARE_DISCORD_API_URL` and `TUTTOFARE_SLACK_API_URL` change the
  platforms' API bases. Tests use `tests/common/fake_chat.rs` in their place.

## Checks and commits

```sh
just check        # fmt, clippy, oxlint (lint + type-check), react-doctor, api-check, tests, release build
```

`lefthook.yml` runs formatting, lint (oxlint also type-checks) and api-check on commit, tests on push, and checks commit
messages are [Conventional Commits](https://www.conventionalcommits.org) with `cog verify`.

## Release

Releases are cut by [release-please](https://github.com/googleapis/release-please): every push to `main`
updates a release PR from the Conventional Commits since the last tag. Merging it bumps the version in
`Cargo.toml`/`Cargo.lock`, writes `CHANGELOG.md`, tags `vX.Y.Z` and runs `.github/workflows/publish.yml`,
which pushes the image to `ghcr.io/<owner>/<repo>` (`X.Y.Z`, `X.Y`, `latest`). Run `publish` by hand to
republish a tag.

```sh
just build                    # target/release/tuttofare with the web app embedded
docker build -t tuttofare .   # or the container image
tuttofare serve --origin https://tuttofare.example.com --listen 0.0.0.0:8080
```

Configuration is flags or env: `TUTTOFARE_DATABASE_URL`, `TUTTOFARE_LISTEN`, `TUTTOFARE_ORIGIN`,
`TUTTOFARE_DATA_DIR`, `TUTTOFARE_SECRET_KEY`, `TUTTOFARE_RUNTIME_DIR`, `TUTTOFARE_PI_BIN`,
`TUTTOFARE_DOCKER_BIN`, `TUTTOFARE_DOCKER_IMAGE`, `RUST_LOG`.
