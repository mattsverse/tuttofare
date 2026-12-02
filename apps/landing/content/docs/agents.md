---
title: Agents
description: "Making agents, how they keep running, the questions they ask, and the tools every agent gets."
group: Use
order: 1
---

## Making an agent

An agent has a **name**, a **model** (`provider/model`), optional **instructions** (its standing brief,
written to `instructions.md` in its home), a **description** and an **avatar**. Make one with **+** in the
sidebar, or `POST /api/v1/spaces/{space_id}/agents`.

You can change any of these later; changing the model or instructions restarts the agent's process, and the
conversation carries on. To switch an agent's model or provider, open its details and pick another model under
**Model**: it saves at once, and the next reply comes from the new model with the whole conversation so far. A
running agent stops what it was doing when it switches.

## Running, stopping, restarting

Whether an agent should run is stored with it, so it survives restarts:

- When the server starts, it resumes every agent that was running.
- When the server shuts down, it stops the processes without changing that setting.
- When a process exits on its own, it restarts with backoff (1 second, doubling up to a minute). The
  agent's status shows the last error.

Stopping an agent from its panel ends its process until you start it again. Its conversation stays.

## Questions

When an agent needs a decision, it asks with its `ask_user` tool: a yes or no (with labels such as Approve and
Reject), one of a few options, any of a few options (checkboxes), or free text. The run pauses, the agent
shows a question mark in the sidebar, and the question appears in the conversation until someone answers it.

Text boxes grow with what you type: Enter starts a new line, and Ctrl+Enter (⌘+Enter on a Mac) or the Send
button sends. When the agent allows it, you can add a note to your pick, or skip the options and answer in
your own words.

An agent can ask up to 10 questions at once, such as a round of questions about a plan. They come one at a
time, with Back and Next (Ctrl+Enter or ⌘+Enter goes to the next one), and every question needs an answer.
After the last one, a review lists your answers: pick one to change it, then Send them all. Dismissing the
form tells the agent you did not answer.

## What every agent can do for itself

Besides pi's own tools (files, shell and search in its working directory), each agent gets:

| Tool | What it does |
| --- | --- |
| `get_profile`, `set_description`, `set_avatar` | Read and update its own profile. |
| `list_triggers`; `create_`, `update_` and `delete_` `schedule`, `watch` and `webhook` | Propose changes to its own [triggers](/docs/triggers). An owner approves each one first. |
| `list_approvals`, `withdraw_approval` | See its requests and what became of them, or take one back. |
| `remember`, `recall`, `update_memory`, `forget` | Keep [memories](#memories) across conversations. |
| `list_agents`, `send_message` | See the other agents of its space and message them. |
| `spawn_subagent`, `list_subagents`, `message_subagent`, `stop_subagent` | Run helpers. |
| `ask_user` | Ask a person. |

These tools reach only the agent's own row, triggers and memories, and need no credentials.

## Memories

An agent writes down what it will need in later conversations, such as what you prefer, who is who or why
something was decided. Each memory is a short note of up to 4 KB. When it starts, an agent's instructions list
all its pinned memories (up to 8 KB together) and up to its 20 latest (8 KB at most); it searches the rest with `recall`, which matches word forms
("deploying" finds "deploys").

Memories belong to one agent: other agents and its sub-agents cannot read them. People of the space see them,
and search them, in the agent's details panel; only the agent changes them. Ask it to remember or forget
something and it will.

## Messages between agents

`send_message` delivers a prompt to another agent of the same space, by id or exact name. The other agent
sees who sent it, and answers with its own `send_message`. Stopped agents cannot be messaged.

## Sub-agents

An agent can start helpers for work that would block it: `spawn_subagent` takes a task, a prompt and,
optionally, a name and model, and returns at once. A sub-agent:

- shares the working directory and computer of its parent (unless started on a separate computer, below), and
  gets its instructions, connectors and skills;
- runs on the model the parent names, else the agent's **Sub-agent model** setting, else the parent's own model.
  If the sub-agent model is unavailable, it runs on the parent's model and a warning says so;
- has the computer tools, `message_parent` and `ask_user`, but cannot change its profile or message other
  agents. Its questions to people appear in its parent's conversation, labelled with its name, and your answer
  goes straight to it; the parent only sees that it is waiting for you;
- reports back each time it settles: its last message is delivered to the parent;
- stops after 10 minutes idle, and is deleted 10 minutes after reporting unless given new work.

For work that needs isolation, the parent can pass `computer: "separate"`. The sub-agent then gets a fresh
computer like the parent's (or one on the space's default provider) and works only there, through the computer
tools: it cannot reach the parent's files, so the parent puts what it needs in the prompt, or it fetches it
itself. It cannot use skills. Each time it reports, `/root/outputs` on its computer is copied to
`subagents/<name>-<short id>/` in the parent's working directory, replacing the previous copy. Its computer
is deleted with it, also when it fails or crashes or its parent is deleted; a stopped one keeps it until cleared. An agent
can have at most 3 sub-agents on a separate computer at once.

`max_subagents` (default 5, from 0 to 20; 0 turns the tools off) caps how many run at once. Stopping or
deleting an agent does the same to its sub-agents.

## Where its files are

Each agent has a folder `<data-dir>/agents/<id>/` with `home`, `work`, `sessions` and `memories.db` (its
memories, a SQLite file even when the server uses Postgres). Its process gets a
cleared environment: only `PATH`, `LANG`, `LC_ALL`, `TZ`, `TMPDIR`, its own `HOME`, and the space's secrets.
